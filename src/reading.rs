//! Agent reads are compact by default. Page offsets count Unicode scalar
//! values in the original field, while budgets include all JSON escaping.
use crate::Record;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub(crate) fn option(
    q: &Value,
    key: &str,
    default: usize,
    min: usize,
    max: usize,
) -> Result<usize> {
    let Some(raw) = q.get(key) else {
        return Ok(default);
    };
    raw.as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| (min..=max).contains(n))
        .with_context(|| format!("{key} must be an integer in {min}..={max}"))
}

fn budget(q: &Value) -> Result<usize> {
    option(q, "budget", 4096, 1024, 131072)
}

fn width(c: char) -> usize {
    match c {
        '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        '\0'..='\u{1f}' => 6,
        _ => 1,
    }
}

// Match serde_json's compact encoding without allocating an escaped copy
// of a potentially large result or diagnostic.
pub(crate) fn chars(value: &Value) -> usize {
    match value {
        Value::Null | Value::Bool(true) => 4,
        Value::Bool(false) => 5,
        Value::Number(n) => n.to_string().len(),
        Value::String(s) => 2 + s.chars().map(width).sum::<usize>(),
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
    let mut request = json!({"op":"read","root":root,"id":row["id"]});
    if row["revision"].is_i64() {
        request["revision"] = row["revision"].clone();
    }
    request
}

// Checks can run repeatedly at the same revision. Bind a continuation to
// the original job so it can never splice together two different results.
fn continuation(record: &Value, field: &str, cap: usize, offset: usize) -> Value {
    let mut next = read_request(&record["root"], record);
    next["field"] = json!(field);
    next["budget"] = json!(cap);
    next["offset"] = json!(offset);
    if matches!(field, "source" | "output" | "stderr") && record["job"]["id"].is_string() {
        next["job"] = record["job"]["id"].clone();
    }
    next
}

fn page(record: &Value, q: &Value, field: &str, cap: usize) -> Result<Value> {
    let value = match field {
        "content" | "formal" => &record[field],
        "output" | "stderr" if record["result"].is_object() => &record["result"][field],
        "output" | "stderr" => &record["legacy_result"][field],
        "source" => &record["check"]["source"],
        _ => anyhow::bail!("Choose content, formal, output, stderr or source"),
    };
    let s = value
        .as_str()
        .with_context(|| format!("No {field} available for this revision"))?;
    let total = s.chars().count();
    let start = option(q, "offset", 0, 0, usize::MAX)?;
    let limit = option(q, "limit", cap, 1, usize::MAX)?;
    ensure!(
        start <= total,
        "Offset exceeds the {total} characters in {field}"
    );
    let tail = if total == s.len() {
        &s[start..]
    } else {
        &s[s.char_indices().nth(start).map_or(s.len(), |(i, _)| i)..]
    };
    let mut out = json!({
        "root":record["root"],"id":record["id"],"revision":record["revision"],
        "status":record["status"],"field":field,"offset":start,"total":total,"text":""
    });
    if matches!(field, "output" | "stderr") && archived(record) {
        out["archived"] = json!(true);
    }
    let (text, n) = prefix(tail, cap.saturating_sub(chars(&out)), limit);
    if start + n == total {
        out["text"] = json!(text);
    } else {
        // Reserve space for the largest possible next offset before slicing.
        let mut next = continuation(record, field, cap, total);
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
fn add(out: &mut Value, key: &str, value: &Value, cap: usize) -> bool {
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

pub(crate) fn archived(row: &Value) -> bool {
    row["legacy_result"].is_object() && !row["job"].is_object()
}

fn brief_check(check: &Value, cap: usize) -> Value {
    let mut brief = json!({"status":check["status"]});
    for key in [
        "error",
        "verification",
        "errors",
        "goals",
        "gaps",
        "warnings",
    ] {
        if add(&mut brief, key, &check[key], cap) {
            continue;
        }
        if let Some(first) = check[key].as_array().and_then(|a| a.first()) {
            let message = first
                .as_str()
                .or_else(|| first["text"].as_str())
                .unwrap_or("");
            let (snippet, _) = prefix(message, cap / 2, 512);
            if !snippet.is_empty() {
                add(&mut brief, key, &json!([snippet]), cap);
            }
        }
    }
    brief
}

fn compact(r: &Value, cap: usize) -> Result<Value> {
    let mut detail = read_request(&r["root"], r);
    detail["detail"] = json!(true);
    let mut out = json!({
        "root":r["root"], "id":r["id"], "revision":r["revision"],
        "kind":r["kind"], "status":r["status"], "version":r["version"],
        "truncated":true, "detailRequest":detail
    });
    let run = if r["result"].is_object() {
        &r["result"]
    } else {
        &r["legacy_result"]
    };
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
        chars(&continuation(r, "output", cap, cap)) + "pageRequest".len() + 5
    } else {
        0
    };
    let metadata_cap = cap.saturating_sub(reserve);
    for key in [
        "role",
        "stale",
        "previouslyChecked",
        "certified",
        "pinned",
        "validation",
        "archived",
    ] {
        add(&mut out, key, &r[key], metadata_cap);
    }
    if let Some(links) = r["links"].as_array()
        && !add(&mut out, "links", &r["links"], metadata_cap)
    {
        out["linkCount"] = json!(links.len());
        out["linksOmitted"] = json!(true);
    }
    add(&mut out, "invalidated", &r["invalidated"], metadata_cap);
    if r["job"].is_object() {
        let job = json!({"id":r["job"]["id"],"status":r["job"]["status"]});
        add(&mut out, "job", &job, metadata_cap);
    }
    if run.is_object() {
        let mut brief = json!({"status":run["status"]});
        for key in ["exitCode", "phase", "evidence", "error", "warning"] {
            add(&mut brief, key, &run[key], cap / 4);
        }
        add(&mut out, "result", &brief, metadata_cap);
    }
    if check.is_object() {
        add(
            &mut out,
            "check",
            &brief_check(check, cap / 3),
            metadata_cap,
        );
    }
    for key in [
        "title",
        "agent",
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
            out["pageRequest"] = continuation(r, key, cap, count);
            break;
        }
    }
    for key in ["updated", "tag", "scope"] {
        add(&mut out, key, &r[key], cap);
    }
    ensure!(chars(&out) <= cap, "Budget too small for record identity");
    Ok(out)
}

pub(crate) fn read(mut record: Value, q: &Value) -> Result<Value> {
    let cap = budget(q)?;
    if q.get("field").is_some() || q.get("offset").is_some() || q.get("limit").is_some() {
        return page(&record, q, q["field"].as_str().unwrap_or("content"), cap);
    }
    if q["detail"] == true {
        return Ok(record);
    }
    if archived(&record) {
        record["archived"] = json!(true);
    }
    // Keep runtime metadata such as paths and input hashes in detail reads.
    if let Some(job) = record["job"].as_object_mut() {
        job.retain(|key, _| matches!(key.as_str(), "id" | "status"));
    }
    for key in ["result", "check"] {
        if let Some(result) = record[key].as_object_mut() {
            result.remove("environment");
            result
                .retain(|_, v| !v.is_null() && v != "" && !v.as_array().is_some_and(Vec::is_empty));
        }
    }
    if record["result"].is_object()
        && let Some(fields) = record.as_object_mut()
    {
        fields.remove("legacy_result");
    }
    record
        .as_object_mut()
        .context("Missing record")?
        .retain(|_, v| !v.is_null() && v != "" && !v.as_array().is_some_and(|a| a.is_empty()));
    let large = [
        "/content",
        "/formal",
        "/result/output",
        "/result/stderr",
        "/check/source",
        "/check/localSource",
        "/legacy_result/output",
        "/legacy_result/stderr",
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
    compact(&record, cap)
}

pub(crate) fn list(roots: &[Record], q: &Value) -> Result<Value> {
    let row = |r: &Record| {
        json!({
            "id":r.id, "title":r.title, "agent":r.agent, "updated":r.updated, "revision":r.revision
        })
    };
    let hint = if roots.is_empty() {
        "Use write with objective to name the conjecture, or start with content. Share the returned root, set agent per contributor and use area, title and role to organize work. Send guide for examples."
    } else {
        "Pass root with a selected investigation ID."
    };
    // Existing catalog consumers need every saved root. The implicit
    // multi-investigation handoff always stays within its context budget.
    if q["op"] == "list"
        && ["budget", "limit", "offset"]
            .iter()
            .all(|k| q.get(k).is_none())
    {
        return Ok(json!({"investigations":roots.iter().map(row).collect::<Vec<_>>(),"next":hint}));
    }

    let cap = budget(q)?;
    let total = roots.len();
    let start = option(q, "offset", 0, 0, usize::MAX)?.min(total);
    let limit = option(q, "limit", total.max(1), 1, usize::MAX)?;
    let mut out = json!({"investigations":[], "next":hint, "offset":start, "total":total});
    let mut next = json!({"op":"list","budget":cap,"limit":limit,"offset":total});
    let continuation = json!({"pageRequest":next,"nextOffset":total,"truncated":true});
    let mut space = cap.saturating_sub(chars(&out) + chars(&continuation));
    let mut rows = vec![];
    for root in roots.iter().skip(start).take(limit) {
        let mut entry = row(root);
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
            "links":[{"id":"@2","rel":"related","revision":2,"version":1}]
        })
    }

    fn collect(r: &Value, mut q: Value) -> Result<String> {
        let mut text = String::new();
        loop {
            let reply = read(r.clone(), &q)?;
            assert!(reply.to_string().chars().count() <= budget(&q)?);
            let chunk = reply["text"].as_str().unwrap();
            text.push_str(chunk);
            if reply.get("pageRequest").is_none() {
                break;
            }
            q = reply["pageRequest"].clone();
            assert_eq!(q["revision"], r["revision"]);
            assert_eq!(q["root"], r["root"]);
            assert_eq!(q["id"], r["id"]);
            assert_eq!(
                q["offset"],
                reply["offset"].as_u64().unwrap() + chunk.chars().count() as u64
            );
            assert!(!chunk.is_empty());
        }
        Ok(text)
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
            let reply = read(r.clone(), &json!({"budget":1024}))?;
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
    fn large_handoffs_keep_their_contributor_and_work_area() -> Result<()> {
        let mut r = record();
        r["kind"] = json!("document");
        r["role"] = json!("handoff");
        r["area"] = json!("Boundary cases");
        r["agent"] = json!("lab");
        r["content"] = json!("Long finding. ".repeat(1200));
        let reply = read(r.clone(), &json!({"budget":1024}))?;
        for key in ["agent", "area", "role"] {
            assert_eq!(reply[key], r[key]);
        }
        assert_eq!(reply["pageRequest"]["field"], "content");
        assert!(chars(&reply) <= 1024);
        Ok(())
    }

    #[test]
    fn archived_output_stays_labeled_and_pages_at_unicode_boundaries() -> Result<()> {
        let mut r = record();
        let text = "∀x∈ℕ\n".repeat(560);
        r["legacy_result"] = json!({"output":text,"status":"finished"});
        let head = read(r.clone(), &json!({"budget":1024}))?;
        assert_eq!(head["archived"], true);
        let page = read(r.clone(), &head["pageRequest"])?;
        assert_eq!(page["archived"], true);
        assert_eq!(
            head["result"]["output"].as_str().unwrap().to_owned()
                + &collect(&r, head["pageRequest"].clone())?,
            text
        );
        let end = read(r, &json!({"field":"output","offset":text.chars().count()}))?;
        assert_eq!(end["text"], "");
        assert!(end["pageRequest"].is_null());
        Ok(())
    }

    #[test]
    fn paginated_reads_are_lossless_across_unicode_and_json_escapes() -> Result<()> {
        let mut r = record();
        let text = "∃🌿\0\"\\\n\t\r\u{8}\u{c}\u{1f}α".repeat(460);
        r["content"] = json!(text);
        let reply = read(r.clone(), &json!({}))?;
        assert!(chars(&reply) <= 4096);
        assert_eq!(reply["links"], r["links"]);
        assert_eq!(read(r.clone(), &reply["detailRequest"])?, r);
        assert_eq!(
            reply["content"].as_str().unwrap().to_owned()
                + &collect(&r, reply["pageRequest"].clone())?,
            text
        );
        assert_eq!(
            collect(
                &r,
                json!({"field":"content","offset":2,"limit":220,"budget":1024})
            )?,
            text.chars().skip(2).collect::<String>()
        );
        assert!(read(r.clone(), &json!({"field":"source"})).is_err());
        assert!(read(r, &json!({"offset":999999})).is_err());
        Ok(())
    }

    #[test]
    fn compact_records_keep_diagnostics_and_never_return_incomplete_pins() -> Result<()> {
        let mut r = record();
        r["links"] = json!(vec![r["links"][0].clone(); 120]);
        let text = "🙃".repeat(1500);
        r["check"] =
            json!({"status":"repair","errors":[{"text":"unknown identifier"}],"source":text});
        let reply = read(r.clone(), &json!({"budget":1024}))?;
        assert!(chars(&reply) <= 1024);
        assert_eq!(reply["linkCount"], 120);
        assert_eq!(reply["linksOmitted"], true);
        assert!(reply.get("links").is_none());
        assert_eq!(reply["check"]["errors"][0]["text"], "unknown identifier");
        assert_eq!(collect(&r, reply["pageRequest"].clone())?, text);
        r["formal"] = json!(text);
        r["result"] = json!({"output":text,"stderr":text});
        for field in ["output", "stderr", "formal"] {
            assert_eq!(collect(&r, json!({"field":field,"budget":1024}))?, text);
        }
        Ok(())
    }

    #[test]
    fn multi_root_handoffs_page_even_when_the_first_title_is_enormous() -> Result<()> {
        let roots: Vec<_> = (0..20)
            .map(|i| Record {
                id: format!("root-{i}"),
                title: if i == 0 {
                    "\0".repeat(1024)
                } else {
                    "Title".to_string()
                },
                ..Record::default()
            })
            .collect();
        let mut q = json!({"op":"context","budget":1024,"limit":4});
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
            q = reply["pageRequest"].clone();
            assert_eq!(q["offset"], seen);
        }
        assert_eq!(seen, roots.len());
        assert_eq!(
            list(&roots, &json!({"op":"list"}))?["investigations"]
                .as_array()
                .unwrap()
                .len(),
            roots.len()
        );
        Ok(())
    }
}
