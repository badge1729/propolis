//! Agent reads are compact by default. Page offsets count Unicode scalar
//! values in the original field, while budgets include all JSON escaping.
use crate::{
    protocol::{Op, Query, Route, reference},
    store::Investigation,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub(crate) fn program_finished(status: &Value) -> bool {
    status == "finished"
}

/// Independent review withholds verdicts, so it cannot safely present a
/// failed or interrupted run's partial stdout as if it were complete.
pub(crate) fn review_output(row: &Value) -> Option<&str> {
    let result = row.get("result")?;
    let status = result.get("status").unwrap_or(&row["status"]);
    if !program_finished(status) || row["archived"] == true || row["stale"] == true {
        return None;
    }
    result["output"].as_str()
}

pub(crate) const DEFAULT_BUDGET: usize = 4096;

/// Allocate the warning before rendering optional content. The final check
/// includes escaped text, navigation, and every response-level field.
pub(crate) fn render(
    q: &Query,
    warning: Option<String>,
    build: impl FnOnce(&Query) -> Result<Value>,
) -> Result<Value> {
    let bounded = q.op == Op::Context
        || matches!(q.op, Op::Read | Op::Write)
            && (!q.detail || q.field.is_some() || q.offset.is_some() || q.limit.is_some());
    let cap = q.requested_budget();
    let key = "environmentWarning";
    let mut scoped;
    let reply = if let Some(mut message) = warning {
        let query = if bounded {
            let (head, _) = prefix(&message, cap / 4, cap);
            if head.len() < message.len() {
                message.truncate(head.len());
                message.push('…');
            }
            scoped = q.clone();
            scoped.reserved = key.len() + 4 + string_chars(&message);
            &scoped
        } else {
            q
        };
        let mut reply = build(query)?;
        if reply["unchanged"] != true {
            reply[key] = message.into();
        }
        reply
    } else {
        build(q)?
    };
    ensure!(
        !bounded || chars(&reply) <= cap,
        "Increase budget to fit the response"
    );
    Ok(reply)
}

pub(crate) fn page_guard(keys: impl serde::Serialize) -> String {
    crate::json_digest(&keys).expect("JSON page identities")
}

fn width(c: char) -> usize {
    match c {
        '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        '\0'..='\u{1f}' => 6,
        _ => 1,
    }
}

pub(crate) fn string_chars(s: &str) -> usize {
    2 + s.chars().map(width).sum::<usize>()
}

// Match serde_json's compact encoding without allocating an escaped copy
// of a potentially large result or diagnostic.
pub(crate) fn chars(value: &Value) -> usize {
    match value {
        Value::Null | Value::Bool(true) => 4,
        Value::Bool(false) => 5,
        Value::Number(n) => n.to_string().len(),
        Value::String(s) => string_chars(s),
        Value::Array(a) => 2 + a.len().saturating_sub(1) + a.iter().map(chars).sum::<usize>(),
        Value::Object(o) => {
            2 + o.len().saturating_sub(1)
                + o.iter()
                    .map(|(k, v)| 3 + k.chars().map(width).sum::<usize>() + chars(v))
                    .sum::<usize>()
        }
    }
}

// room counts encoded characters. The returned count is in the original text.
pub(crate) fn prefix(s: &str, room: usize, limit: usize) -> (&str, usize) {
    let mut left = room;
    let mut count = 0;
    for (i, c) in s.char_indices() {
        let cost = width(c);
        if count == limit || cost > left {
            return (&s[..i], count);
        }
        count += 1;
        left -= cost;
    }
    (s, count)
}

pub(crate) fn read_request(root: &Value, row: &Value) -> Value {
    // Multiple checks can run against the same revision. For a job event
    // the record ID alone would take the reader to a different receipt.
    if row["kind"] == "job" && row["job"].is_string() {
        return json!({"op":"job","root":root,"job":row["job"]});
    }
    if row["subject"].is_string() {
        return json!({"op":"job","root":root,"job":row["id"]});
    }
    if row["scratch"] == true {
        return json!({"op":"job","root":root,"job":row["job"]["id"]});
    }
    read_pin(
        root,
        &row["id"],
        row["revision"].as_i64(),
        row["review"] == true,
    )
}

pub(crate) fn read_pin(
    root: impl serde::Serialize,
    id: impl serde::Serialize,
    revision: Option<i64>,
    review: bool,
) -> Value {
    let mut request = reference(root, id, revision);
    request["op"] = json!("read");
    if review {
        request["review"] = json!(true);
    }
    request
}

fn detail_request(route: Route, record: &Value) -> Value {
    let mut detail = read_request(&record["root"], record);
    detail["detail"] = json!(true);
    if detail["op"] == "read" && record["job"]["id"].is_string() {
        detail["job"] = record["job"]["id"].clone();
    }
    route.request(detail)
}

// One response shape for every active execution, including publication.
pub(crate) fn pending(
    mut row: Value,
    root: &str,
    id: &str,
    phase: crate::store::Phase,
    q: &Query,
) -> Value {
    debug_assert!(phase.active());
    row["status"] = "pending".into();
    row["job"]["id"] = id.into();
    row["job"]["status"] = phase.name().into();
    row["next"] = next_job(root, id, q);
    row
}

fn next_job(root: &str, id: &str, q: &Query) -> Value {
    // Preserve the selected page across waits. The previous wait deadline
    // belongs to that one call, not to the next attempt.
    let mut next = if q.op == Op::Job {
        q.request()
    } else {
        q.route.request(json!({}))
    };
    next.as_object_mut().unwrap().remove("waitMs");
    next["op"] = json!("job");
    next["root"] = json!(root);
    next["job"] = json!(id);
    next["wait"] = json!(true);
    if q.detail {
        next["detail"] = json!(true);
    }
    next
}

pub(crate) fn events_request(root: impl serde::Serialize, since: u64) -> Value {
    json!({"op":"events","root":root,"since":since,"waitMs":10000})
}

// Use only saved revisions. A job can report an older revision or have a
// different submitter. Show at most one record per teammate and never attach
// old authorship to a record subsequently edited by the reader.
pub(crate) fn record_reply(row: Value, q: &Query, events: &[crate::store::Event]) -> Result<Value> {
    let mut out = read(row, q)?;
    if q.review || out["status"] == "historical" {
        return Ok(out);
    }
    let Some(cursor) = events.last().and_then(|e| e.seq).map(|seq| seq as u64) else {
        return Ok(out);
    };
    let reader = q.agent.as_deref().unwrap_or("main");
    let mut records = std::collections::HashSet::new();
    let mut authors = std::collections::HashSet::from([reader]);
    let mut team = Vec::new();
    for event in events.iter().rev() {
        if event.kind == "job" || event.id == out["id"] || event.id == out["root"] {
            continue;
        }
        let Some(agent) = event.agent.as_deref() else {
            continue;
        };
        let id = event.id.as_str();
        if !records.insert(id) || !authors.insert(agent) {
            continue;
        }
        let title = event.title.as_deref().unwrap_or_default();
        let (label, _) = prefix(title, 64, 64);
        let mut item = json!({"agent":agent,"readRequest":q.route.request(event.read_request())});
        if !label.is_empty() {
            item["title"] = if label == title {
                json!(label)
            } else {
                json!(format!("{label}…"))
            };
        }
        team.push(item);
        if team.len() == 2 {
            break;
        }
    }
    if team.is_empty() && reader == "main" {
        return Ok(out);
    }
    let request = q.route.request(events_request(&out["root"], cursor));
    add(&mut out, "eventsRequest", &request, q.budget());
    while !team.is_empty() && !add(&mut out, "team", &json!(team), q.budget()) {
        team.pop();
    }
    Ok(out)
}

// Checks can run repeatedly at the same revision. Bind a continuation to
// the original job so it can never splice together two different results.
fn continuation(q: &Query, record: &Value, field: &str, offset: usize) -> Value {
    let mut next = q.route.request(read_request(&record["root"], record));
    next["field"] = json!(field);
    next["budget"] = json!(q.requested_budget());
    next["offset"] = json!(offset);
    if matches!(field, "source" | "output" | "stderr") && record["job"]["id"].is_string() {
        next["job"] = record["job"]["id"].clone();
    }
    next
}

fn identity(record: &Value) -> Value {
    let mut out = if record["subject"].is_string() {
        let mut job = json!({"root":record["root"],"id":record["id"],"subject":record["subject"],
            "revision":record["revision"],"version":record["version"],
            "lane":record["lane"],"outcome":record["outcome"]});
        if record["scratch"] == true {
            job["scratch"] = json!(true);
        }
        job
    } else if record["scratch"] == true {
        json!({"root":record["root"],"scratch":true,"job":record["job"]})
    } else {
        json!({"root":record["root"],"id":record["id"],"revision":record["revision"]})
    };
    if record["review"] == true {
        out["review"] = json!(true);
    } else {
        out["status"] = record["status"].clone();
    }
    out
}

pub(crate) fn page(record: &Value, q: &Query) -> Result<Value> {
    let field = q.field.as_deref().unwrap_or("content");
    let cap = q.budget();
    let value = match field {
        "content" | "formal" => &record[field],
        "output" | "stderr" => &record["result"][field],
        "source" => &record["check"]["source"],
        _ => anyhow::bail!("Choose content, formal, output, stderr or source"),
    };
    let s = value
        .as_str()
        .with_context(|| format!("No {field} available for this revision"))?;
    let total = s.chars().count();
    let start = q.offset.unwrap_or_default();
    let limit = q.limit.unwrap_or(q.requested_budget());
    ensure!(
        start <= total,
        "Offset exceeds the {total} characters in {field}"
    );
    let tail = if total == s.len() {
        &s[start..]
    } else {
        &s[s.char_indices().nth(start).map_or(s.len(), |(i, _)| i)..]
    };
    let mut out = identity(record);
    out["field"] = json!(field);
    out["offset"] = json!(start);
    out["total"] = json!(total);
    out["text"] = json!("");
    if matches!(field, "source" | "output" | "stderr") {
        if let Some(job) = record["job"]["id"].as_str()
            && record["review"] != true
        {
            out["job"] = json!({"id":job});
        }
        // Give a standalone output page enough context to interpret it.
        // Never let a long scope or witness crowd out the next offset.
        if let Some(scope) = record["scope"].as_str().filter(|s| !s.is_empty()) {
            let trial = chars(&record["scope"]) + chars(&record["witness"]);
            if trial <= cap / 4 {
                out["scope"] = json!(scope);
                if let Some(case) = record.get("witness") {
                    out["witness"] = case.clone();
                }
            } else {
                out["detailRequest"] = detail_request(q.route, record);
            }
        }
    }
    let (text, n) = prefix(tail, cap.saturating_sub(chars(&out)), limit);
    if start + n == total {
        out["text"] = json!(text);
    } else {
        // Reserve space for the largest possible next offset before slicing.
        let mut next = continuation(q, record, field, total);
        next["limit"] = json!(limit);
        out["pageRequest"] = next;
        out["nextOffset"] = json!(total);
        out["truncated"] = json!(true);
        let (text, n) = prefix(tail, cap.saturating_sub(chars(&out)), limit);
        ensure!(n > 0, "Budget too small for continuation");
        out["text"] = json!(text);
        out["pageRequest"]["offset"] = json!(start + n);
        out["nextOffset"] = json!(start + n);
    }
    ensure!(chars(&out) <= cap, "Budget too small for page metadata");
    Ok(out)
}

// Only insert complete properties. In particular an incomplete link array
// could drop dependencies if an agent used it as a replacement during edit.
pub(crate) fn add(out: &mut Value, key: &str, value: &Value, cap: usize) -> bool {
    if value.is_null() || value.as_str().is_some_and(|s| s.len() > 4 * cap) {
        return false;
    }
    if chars(out) + key.len() + 4 + chars(value) <= cap {
        out[key] = value.clone();
        true
    } else {
        false
    }
}

pub(crate) fn brief_check(check: &Value, cap: usize) -> Value {
    let mut brief = json!({"status":check["status"]});
    for key in [
        "error",
        "errors",
        "gaps",
        "goals",
        "delta",
        "verification",
        "warnings",
    ] {
        if add(&mut brief, key, &check[key], cap) {
            continue;
        }
        let first = check[key]
            .as_array()
            .and_then(|a| a.first())
            .unwrap_or(&check[key]);
        if let Some(message) = first.as_str().or_else(|| first["text"].as_str()) {
            let (snippet, _) = prefix(message, cap / 2, 512);
            // The failure can belong to a helper. Preserve the exact
            // location even when the full diagnostic is too large.
            let mut item = json!(snippet);
            if first.is_object() {
                item = json!({"text":snippet});
                for field in ["source", "revision", "line", "column"] {
                    if let Some(value) = first.get(field) {
                        item[field] = value.clone();
                    }
                }
            }
            if check[key].is_array() {
                item = Value::Array(vec![item]);
            }
            add(&mut brief, key, &item, cap);
        }
    }
    brief
}

fn compact(q: &Query, r: &Value) -> Result<Value> {
    let cap = q.budget();
    let route = q.route;
    let mut out = identity(r);
    if r["scratch"] != true && r["subject"].is_null() {
        out["kind"] = r["kind"].clone();
        out["version"] = r["version"].clone();
    }
    out["truncated"] = json!(true);
    out["detailRequest"] = detail_request(route, r);
    // Navigation and identity must survive even if the scope or title alone
    // could fill the reply. All optional presentation goes in the space left.
    if r["next"].is_object() {
        out["next"] = r["next"].clone();
    }
    if r["job"].is_object() && r["scratch"] != true && r["review"] != true {
        out["job"] = json!({"id":r["job"]["id"],"status":r["job"]["status"]});
        if let Some(revision) = r["job"].get("revision") {
            out["job"]["revision"] = revision.clone();
        }
    }
    let run = &r["result"];
    let check = &r["check"];
    let fields = [
        ("formal", &r["formal"]),
        ("stderr", &run["stderr"]),
        ("output", &run["output"]),
        ("content", &r["content"]),
        ("source", &check["source"]),
    ];
    let last = fields
        .iter()
        .rposition(|(_, value)| value.as_str().is_some_and(|s| !s.is_empty()));
    // Reserve the longest field name and the largest possible prefix offset.
    // Optional metadata must not consume the space needed for continuation.
    let reserve = if last.is_some() {
        // The longest job-backed key is one character shorter than content.
        chars(&continuation(q, r, "output", cap)) + "pageRequest".len() + 5
    } else {
        0
    };
    let metadata_cap = cap.saturating_sub(reserve);
    if out["job"].is_object() && r["job"]["agent"].is_string() {
        let extra = metadata_cap.saturating_sub(chars(&out));
        let room = chars(&out["job"]) + extra;
        add(&mut out["job"], "agent", &r["job"]["agent"], room);
    }
    for key in [
        "stale",
        "previouslyChecked",
        "certified",
        "revised",
        "finishRequest",
        "completion",
        "pinned",
        "validation",
        "archived",
    ] {
        add(&mut out, key, &r[key], metadata_cap);
    }
    // Only this reply knows which records the write invalidated. A later
    // detail read can recover the links, but not that change set.
    if let Some(ids) = r["invalidated"].as_array()
        && !add(&mut out, "invalidated", &r["invalidated"], metadata_cap)
    {
        add(
            &mut out,
            "invalidatedCount",
            &json!(ids.len()),
            metadata_cap,
        );
        add(
            &mut out,
            "dependentsRequest",
            &route.request(json!({"op":"context","root":r["root"],"id":r["id"],"offset":0})),
            metadata_cap,
        );
    }
    if check.is_object() {
        let room = metadata_cap.saturating_sub(chars(&out) + "check".len() + 4);
        add(
            &mut out,
            "check",
            &brief_check(check, (cap / 3).min(room)),
            metadata_cap,
        );
    }
    if let Some(links) = r["links"].as_array()
        && !add(&mut out, "links", &r["links"], metadata_cap)
    {
        add(&mut out, "linksOmitted", &json!(true), metadata_cap);
        add(&mut out, "linkCount", &json!(links.len()), metadata_cap);
    }
    let scoped = (r["scope"].as_str().is_none_or(str::is_empty)
        || add(&mut out, "scope", &r["scope"], metadata_cap))
        && (r["witness"].is_null() || add(&mut out, "witness", &r["witness"], metadata_cap));
    if scoped && run.is_object() {
        let mut brief = json!({});
        if r["review"] != true {
            brief["status"] = run["status"].clone();
        }
        for key in ["exitCode", "phase", "evidence", "error", "warning"] {
            add(&mut brief, key, &run[key], cap / 4);
        }
        add(&mut out, "result", &brief, metadata_cap);
    }

    for key in [
        "title",
        "agent",
        "tag",
        "area",
        "language",
        "name",
        "proofs",
        "changedInputs",
        "modules",
    ] {
        add(&mut out, key, &r[key], metadata_cap);
    }

    // Keep a prefix readers can use immediately. A follow-up reads the
    // remainder of the first cut field from this exact revision.
    for (index, (key, value)) in fields.into_iter().enumerate() {
        let Some(text) = value.as_str().filter(|t| !t.is_empty()) else {
            continue;
        };
        let nested = matches!(key, "output" | "stderr");
        if nested && !scoped {
            continue;
        }
        let room = if key == "source" || (nested && !out["result"].is_object()) {
            0
        } else {
            cap.saturating_sub(chars(&out) + key.len() + 6)
        };
        let (snippet, count) =
            if Some(index) == last && text.len() <= room * 4 && chars(value) <= room + 2 {
                (text, text.chars().count())
            } else {
                prefix(text, room.saturating_sub(reserve), room)
            };
        if !snippet.is_empty() {
            if nested {
                out["result"][key] = json!(snippet);
            } else {
                out[key] = json!(snippet);
            }
        }
        if snippet.len() < text.len() {
            out["pageRequest"] = continuation(q, r, key, count);
            break;
        }
    }
    add(&mut out, "updated", &r["updated"], cap);
    ensure!(chars(&out) <= cap, "Budget too small for record identity");
    Ok(out)
}

// Redact before rendering so a detail or page continuation cannot reintroduce
// an author's identity, unrelated links, diagnostics, or prior verdicts.
fn redact(row: &mut Value) -> Result<()> {
    let completed = review_output(row).is_some();
    let fields = row.as_object_mut().context("Missing record")?;
    if !completed {
        fields.remove("result");
    }
    fields.retain(|key, _| {
        matches!(
            key.as_str(),
            "root"
                | "id"
                | "revision"
                | "version"
                | "kind"
                | "title"
                | "content"
                | "formal"
                | "modules"
                | "links"
                | "name"
                | "language"
                | "scope"
                | "witness"
                | "result"
                | "job"
        )
    });
    if let Some(links) = row.get_mut("links").and_then(Value::as_array_mut) {
        links.retain(|l| l["rel"].as_str().is_some_and(crate::model::is_material));
    }
    if let Some(job) = row.get_mut("job").and_then(Value::as_object_mut) {
        job.retain(|key, _| key == "id");
    }
    if let Some(result) = row.get_mut("result").and_then(Value::as_object_mut) {
        result.retain(|key, _| key == "output");
    }
    row["review"] = json!(true);
    Ok(())
}

pub(crate) fn read(mut record: Value, q: &Query) -> Result<Value> {
    if let Some(finish) = record.get_mut("finishRequest") {
        *finish = q.route.request(finish.take());
    }
    if q.review {
        redact(&mut record)?;
    }
    if q.field.is_some() || q.offset.is_some() || q.limit.is_some() {
        return page(&record, q);
    }
    if q.detail {
        return Ok(record);
    }
    let cap = q.budget();
    // Keep runtime metadata such as paths and input hashes in detail reads.
    if let Some(job) = record["job"].as_object_mut() {
        job.retain(|key, _| matches!(key.as_str(), "id" | "status" | "revision" | "agent"));
    }
    for key in ["result", "check"] {
        if let Some(result) = record[key].as_object_mut() {
            result.remove("environment");
            result.remove("proofTrace");
            result
                .retain(|_, v| !v.is_null() && v != "" && !v.as_array().is_some_and(Vec::is_empty));
        }
    }
    record
        .as_object_mut()
        .context("Missing record")?
        .retain(|key, v| {
            key == "witness"
                || !v.is_null() && v != "" && !v.as_array().is_some_and(|a| a.is_empty())
        });
    let large = [
        "/content",
        "/formal",
        "/result/output",
        "/result/stderr",
        "/check/source",
        "/check/localSource",
    ]
    .iter()
    .any(|p| {
        record
            .pointer(p)
            .and_then(Value::as_str)
            .is_some_and(|s| s.len() > 4 * cap)
    });
    if !large && chars(&record) <= cap {
        return Ok(record);
    }
    compact(q, &record)
}

pub(crate) fn list(roots: &[Investigation], q: &Query) -> Result<Value> {
    let hint = if roots.is_empty() {
        "Open a conjecture with {\"op\":\"open\",\"objective\":\"...\"}. Share its root. Send {\"op\":\"guide\"} for examples."
    } else {
        "Choose an investigation and send its ID as root, or start a client with --root UUID."
    };
    // Existing catalog consumers need every saved root. The implicit
    // multi-investigation catalog always stays within its context budget.
    if q.op == Op::List
        && q.budget.is_none()
        && q.limit.is_none()
        && q.offset.is_none()
        && q.page_guard.is_none()
    {
        return Ok(json!({"total":roots.len(),"investigations":roots,"next":hint}));
    }

    let cap = q.budget();
    let total = roots.len();
    let guard = page_guard(
        roots
            .iter()
            .map(|r| (&r.id, r.revision))
            .collect::<Vec<_>>(),
    );
    if let Some(reply) = q.restart_if_changed(&guard) {
        return Ok(reply);
    }
    let start = q.offset.unwrap_or_default().min(total);
    let limit = q.limit.unwrap_or(total.max(1));
    let mut out = json!({"investigations":[], "next":hint, "offset":start, "total":total});
    let mut next = q
        .route
        .request(json!({"op":"list","budget":cap,"limit":limit,"offset":total,"pageGuard":guard}));
    let continuation = json!({"pageRequest":next,"nextOffset":total,"truncated":true});
    let mut space = cap.saturating_sub(chars(&out) + chars(&continuation));
    let mut rows = vec![];
    for root in roots.iter().skip(start).take(limit) {
        let mut entry = serde_json::to_value(root)?;
        if chars(&entry) > space && rows.is_empty() {
            let (title, _) = prefix(&root.title, space / 2, 120);
            entry = json!({"id":root.id,"revision":root.revision,"title":title,"truncated":true});
        }
        let cost = chars(&entry) + usize::from(!rows.is_empty());
        if cost > space {
            break;
        }
        rows.push(entry);
        space -= cost;
    }
    let end = start + rows.len();
    if end < total {
        ensure!(end > start, "Budget too small for investigation identity");
        next["offset"] = json!(end);
        out["pageRequest"] = next;
        out["nextOffset"] = json!(end);
        out["truncated"] = json!(true);
    }
    out["investigations"] = Value::Array(rows);
    ensure!(chars(&out) <= cap, "Budget too small for list");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> Value {
        json!({
            "root":"f150e71a-4a7a-4216-b6c7-3e7e5b564a5b", "id":"@1", "revision":3,
            "status":"saved", "kind":"note", "title":"Read a mathematical note", "version":1,
            "links":[{"root":"f150e71a-4a7a-4216-b6c7-3e7e5b564a5b","id":"@2","rel":"related","revision":2,"version":1}]
        })
    }

    fn small_read() -> Query {
        Query {
            op: Op::Read,
            budget: Some(1024),
            ..Query::default()
        }
    }

    fn collect(r: &Value, mut request: Value) -> Result<String> {
        let mut text = String::new();
        loop {
            let q: Query = serde_json::from_value(request)?;
            assert_eq!(q.op, Op::Read);
            let reply = read(r.clone(), &q)?;
            assert!(reply.to_string().chars().count() <= q.budget());
            let chunk = reply["text"].as_str().unwrap();
            text.push_str(chunk);
            if reply.get("pageRequest").is_none() {
                break;
            }
            request = reply["pageRequest"].clone();
            assert_eq!(request["revision"], r["revision"]);
            assert_eq!(request["root"], r["root"]);
            assert_eq!(request["id"], r["id"]);
            assert_eq!(
                request["offset"],
                reply["offset"].as_u64().unwrap() + chunk.chars().count() as u64
            );
            assert!(!chunk.is_empty());
        }
        Ok(text)
    }

    #[test]
    fn warnings_preserve_the_wire_budget_across_pages() -> Result<()> {
        let mut r = record();
        let text = "π🌱".repeat(1300);
        r["content"] = json!(text);
        let warning = "Lean unavailable\n".repeat(100);
        let mut q = small_read();
        q.route = Route(Some(42));
        let mut collected = String::new();
        loop {
            let reply = render(&q, Some(warning.clone()), |query| read(r.clone(), query))?;
            assert!(reply.to_string().chars().count() <= 1024);
            assert!(
                reply["environmentWarning"]
                    .as_str()
                    .unwrap()
                    .starts_with("Lean unavailable")
            );
            collected.push_str(
                reply["text"]
                    .as_str()
                    .or_else(|| reply["content"].as_str())
                    .unwrap_or_default(),
            );
            let Some(next) = reply.get("pageRequest") else {
                break;
            };
            assert_eq!(next["budget"], 1024);
            assert_eq!(next["workspace"], "000000000000002a");
            assert!(
                q.offset.is_none() || next["offset"].as_u64().unwrap() > q.offset.unwrap() as u64
            );
            let mut wire = next.clone();
            wire.as_object_mut().unwrap().remove("workspace");
            q = serde_json::from_value(wire)?;
            q.route = Route(Some(42));
        }
        assert_eq!(collected, text);
        Ok(())
    }

    #[test]
    fn size_estimates_match_the_transport_encoding() {
        let controls: String = ('\0'..='\u{1f}').collect();
        let value = json!({
            "🌿\t\"\\": [controls, {}, [], null, true, false, -12, 0.125],
            "terms": {"∀": "ℕ → ℤ\nα\u{2028}β"},
        });
        assert_eq!(chars(&value), value.to_string().chars().count());
    }

    #[test]
    fn metadata_never_displaces_the_first_field_continuation() -> Result<()> {
        let mut r = record();
        let text = "π\"\\\n🌱".repeat(410);
        r["content"] = json!(text);
        for n in [300, 450, 560, 620, 700] {
            r["title"] = json!("t".repeat(n));
            let reply = read(r.clone(), &small_read())?;
            assert!(reply.to_string().chars().count() <= 1024);
            let next = &reply["pageRequest"];
            assert_eq!(next["field"], "content");
            let first = reply["content"].as_str().unwrap_or_default();
            assert_eq!(next["offset"], first.chars().count());
            assert_eq!(first.to_owned() + &collect(&r, next.clone())?, text);
        }
        Ok(())
    }

    #[test]
    fn optional_metadata_never_displaces_the_active_job() -> Result<()> {
        let mut r = record();
        r["job"] = json!({"id":"f695ddcf-8b2b-4435-8794-c4edea635ea5","status":"running"});
        r["status"] = json!("running");
        r["content"] = json!("print(1)\n".repeat(500));
        r["next"] = next_job(
            r["root"].as_str().unwrap(),
            r["job"]["id"].as_str().unwrap(),
            &Query::default(),
        );
        for n in [250, 440, 3500, 3650, 6000] {
            r["scope"] = json!("s".repeat(n));
            for q in [small_read(), Query::default()] {
                let out = read(r.clone(), &q)?;
                assert_eq!(out["next"], r["next"]);
                assert_eq!(out["job"], r["job"]);
                assert_eq!(out["pageRequest"]["field"], "content");
                assert!(chars(&out) <= q.budget());
            }
        }
        Ok(())
    }

    #[test]
    fn large_documents_keep_their_contributor_and_work_area() -> Result<()> {
        let mut r = record();
        r["kind"] = json!("document");
        r["tag"] = json!("example");
        r["area"] = json!("Boundary cases");
        r["agent"] = json!("lab");
        r["content"] = json!("Long finding. ".repeat(1200));
        let reply = read(r.clone(), &small_read())?;
        for key in ["agent", "area", "tag"] {
            assert_eq!(reply[key], r[key]);
        }
        assert_eq!(reply["pageRequest"]["field"], "content");
        assert!(chars(&reply) <= 1024);
        Ok(())
    }

    #[test]
    fn output_pages_at_unicode_boundaries() -> Result<()> {
        let mut r = record();
        let text = "∀x∈ℕ\n".repeat(560);
        r["result"] = json!({"output":text,"status":"finished"});
        let head = read(r.clone(), &small_read())?;
        assert_eq!(
            head["result"]["output"].as_str().unwrap().to_owned()
                + &collect(&r, head["pageRequest"].clone())?,
            text
        );
        let end = read(
            r,
            &Query {
                field: Some("output".into()),
                offset: Some(text.chars().count()),
                ..small_read()
            },
        )?;
        assert_eq!(end["text"], "");
        assert!(end["pageRequest"].is_null());
        Ok(())
    }

    #[test]
    fn paginated_reads_are_lossless_across_unicode_and_json_escapes() -> Result<()> {
        let mut r = record();
        let text = "∃🌿\0\"\\\n\t\r\u{8}\u{c}\u{1f}α".repeat(460);
        r["content"] = json!(text);
        let reply = read(r.clone(), &Query::default())?;
        assert!(chars(&reply) <= DEFAULT_BUDGET);
        assert_eq!(reply["links"], r["links"]);
        assert_eq!(
            read(
                r.clone(),
                &serde_json::from_value(reply["detailRequest"].clone())?
            )?,
            r
        );
        assert_eq!(
            reply["content"].as_str().unwrap().to_owned()
                + &collect(&r, reply["pageRequest"].clone())?,
            text
        );
        assert_eq!(
            collect(
                &r,
                json!({"op":"read","field":"content","offset":2,"limit":220,"budget":1024})
            )?,
            text.chars().skip(2).collect::<String>()
        );
        assert!(
            read(
                r.clone(),
                &Query {
                    field: Some("source".into()),
                    ..small_read()
                }
            )
            .is_err()
        );
        assert!(
            read(
                r,
                &Query {
                    offset: Some(999999),
                    ..small_read()
                }
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn compact_diagnostics_keep_the_failing_helper_location() -> Result<()> {
        let mut r = record();
        r["check"] = json!({"status":"repair","delta":{"firstNewError":"X".repeat(280)},
            "errors":[{"text":"expected a proof\n".repeat(500),
                "line":31,"column":7,"source":"@27","revision":5}]});
        let reply = read(r.clone(), &small_read())?;
        let err = &reply["check"]["errors"][0];
        for field in ["line", "column", "source", "revision"] {
            assert_eq!(err[field], r["check"]["errors"][0][field]);
        }
        assert!(
            err["text"]
                .as_str()
                .unwrap()
                .starts_with("expected a proof")
        );
        assert!(chars(&reply) <= 1024);
        Ok(())
    }

    #[test]
    fn compact_records_keep_diagnostics_and_never_return_incomplete_pins() -> Result<()> {
        let mut r = record();
        r["links"] = json!(vec![r["links"][0].clone(); 120]);
        let text = "🙃".repeat(1500);
        r["check"] =
            json!({"status":"repair","errors":[{"text":"unknown identifier"}],"source":text});
        let reply = read(r.clone(), &small_read())?;
        assert!(chars(&reply) <= 1024);
        assert_eq!(reply["linkCount"], 120);
        assert_eq!(reply["linksOmitted"], true);
        assert!(reply.get("links").is_none());
        assert_eq!(reply["check"]["errors"][0]["text"], "unknown identifier");
        assert_eq!(collect(&r, reply["pageRequest"].clone())?, text);
        r["formal"] = json!(text);
        r["result"] = json!({"output":text,"stderr":text});
        for field in ["output", "stderr", "formal"] {
            assert_eq!(
                collect(&r, json!({"op":"read","field":field,"budget":1024}))?,
                text
            );
        }
        Ok(())
    }

    #[test]
    fn multi_root_catalogs_page_even_when_the_first_title_is_enormous() -> Result<()> {
        let roots: Vec<_> = (0..20)
            .map(|i| Investigation {
                id: format!("root-{i}"),
                title: if i == 0 {
                    "\0".repeat(1024)
                } else {
                    "Title".to_string()
                },
                ..Investigation::default()
            })
            .collect();
        let mut q = Query {
            op: Op::Context,
            budget: Some(1024),
            limit: Some(4),
            ..Query::default()
        };
        let mut seen = 0;
        loop {
            let reply = list(&roots, &q)?;
            assert!(chars(&reply) <= 1024);
            let rows = reply["investigations"].as_array().unwrap();
            assert!(rows.len() <= 4);
            for item in rows {
                assert_eq!(item["id"], roots[seen].id);
                seen += 1;
            }
            if reply.get("pageRequest").is_none() {
                break;
            }
            q = serde_json::from_value(reply["pageRequest"].clone())?;
            assert_eq!(q.op, Op::List);
            assert_eq!(q.offset, Some(seen));
        }
        assert_eq!(seen, roots.len());
        assert_eq!(
            list(
                &roots,
                &Query {
                    op: Op::List,
                    ..Query::default()
                }
            )?["investigations"]
                .as_array()
                .unwrap()
                .len(),
            roots.len()
        );
        Ok(())
    }
}
