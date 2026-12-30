//! Compact evidence for resuming an investigation or independently reviewing an attempt.
use super::{Index, Kind, Row, State, Target, array, material, read_request, short, text};
use crate::{
    protocol::Query,
    reading::{chars, events_request},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::HashSet;

mod select;

// Account for complete fields including JSON escaping. When something cannot
// fit, leave a revision-bound read instead of showing half of a hypothesis.
struct Brief {
    data: Value,
    left: usize,
}

impl Brief {
    fn new(mut data: Value, budget: usize) -> Option<Self> {
        data["truncated"] = json!(false);
        let left = budget.checked_sub(chars(&data))?;
        Some(Self { data, left })
    }

    fn finish(mut self) -> Value {
        if self.data["truncated"] != true {
            self.data.as_object_mut().unwrap().remove("truncated");
        }
        self.data
    }

    fn within(&mut self, cap: usize, write: impl FnOnce(&mut Self)) {
        let reserved = self.left.saturating_sub(cap);
        self.left -= reserved;
        write(self);
        self.left += reserved;
    }

    fn omit(&mut self) {
        self.data["truncated"] = json!(true);
    }

    fn charge(&mut self, cost: usize) -> bool {
        if cost > self.left {
            self.omit();
            return false;
        }
        self.left -= cost;
        true
    }

    fn field(&mut self, name: &str, value: &Value) -> bool {
        let fits = self.charge(name.len() + 4 + chars(value));
        if fits {
            self.data[name] = value.clone();
        }
        fits
    }

    fn overhead(&self, key: &str) -> usize {
        if self.data[key].is_array() {
            1
        } else {
            key.len() + 6
        }
    }

    fn push(&mut self, key: &str, item: Value) -> bool {
        if !self.charge(self.overhead(key) + chars(&item)) {
            return false;
        }
        if item["truncated"] == true {
            self.omit();
        }
        if !self.data[key].is_array() {
            self.data[key] = json!([]);
        }
        self.data[key].as_array_mut().unwrap().push(item);
        true
    }

    fn body(&mut self, row: &Value, fields: &[&str]) {
        if row["preview"] == true {
            self.omit();
            return;
        }
        for &key in fields {
            let value = &row[key];
            if !value.is_null() && value != "" {
                self.field(key, value);
            }
        }
    }

    fn extend(&mut self, key: &str, items: impl Iterator<Item = Value>) {
        for item in items {
            if !self.push(key, item) {
                break;
            }
        }
    }
}

fn follow(root: &Value, row: &Value, review: bool) -> Value {
    let mut read = read_request(root, row);
    if review {
        read["review"] = json!(true);
    }
    read
}

// Link identities remain exact even when another agent has edited the target.
fn reference(db: &Index<'_>, link: &Value, review: bool) -> Value {
    let mut pin = db.pin(link);
    pin["readRequest"] = follow(&db.root.data["id"], link, review);
    if !review && let Target::Current(target) = db.target(link) {
        pin["status"] = target.data["status"].clone();
        if matches!(text(link, "rel"), "requires" | "proves" | "refutes") {
            pin["title"] = json!(short(target.label(), 80));
        }
    }
    pin
}

fn diagnostics(item: &mut Brief, row: Row<'_>) {
    if let Some(job) = row.job() {
        item.field("job", &job);
    }
    if row.state == State::Stale {
        return;
    }
    let row = row.data;
    let check = &row["check"];
    if let Some(v) = check.get("verification") {
        let receipt = json!({"mode":v["mode"], "root":v["root"],
            "theorem":v["theorem"], "freshReplay":v["freshReplay"]});
        item.field("verification", &receipt);
    }
    for key in ["goals", "errors", "gaps"] {
        if let Some(first) = array(check, key).first() {
            item.push(key, first.clone());
            if array(check, key).len() > 1 {
                item.omit();
            }
        }
    }
    item.body(check, &["error", "delta"]);
    if !array(row, "proofs").is_empty() {
        item.field("proofs", &row["proofs"]);
    }
}

// Reuse an exact case only if the claim changed and all other inputs
// still match. Running a saved program always requires an explicit request.
fn retest(db: &Index<'_>, row: Row<'_>) -> Option<Value> {
    if row.state != State::Stale || row.data["witness"].is_null() {
        return None;
    }
    let mut inputs = row.links().iter().filter(|p| p["rel"] == "input");
    let claim = inputs.next()?;
    let head = db.by_id.get(text(claim, "id"))?;
    if head.state == State::Stale
        || !matches!(db.target(claim), Target::Changed)
        || inputs.any(|p| db.target(p).stale())
    {
        return None;
    }
    Some(json!({"op":"run","root":db.root.id,"id":row.id,
        "revision":row.data["revision"],"against":head.data["revision"]}))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Focus,
    Neighbor,
    Review,
    Input,
}

fn summary(db: &Index<'_>, row: Row<'_>, view: View, cap: usize) -> Option<Value> {
    let independent = matches!(view, View::Review | View::Input);
    let mut data = if independent {
        row.identity()
    } else {
        row.card()
    };
    if view == View::Neighbor {
        data["readRequest"] = read_request(&db.root.data["id"], row.data);
    }
    // Scope must be exact. A card may carry only a short label.
    data.as_object_mut()?.remove("scope");
    let mut item = Brief::new(data, cap)?;
    let scoped = text(row.data, "scope").is_empty() || item.field("scope", &row.data["scope"]);
    if !independent
        && scoped
        && let Some(request) = retest(db, row)
    {
        item.field("retestRequest", &request);
    }
    if !independent && row.kind == Kind::Proof {
        if row.reusable() {
            item.field(
                "pin",
                &crate::protocol::reference(&db.root.data["id"], row.data),
            );
        }
        for key in ["signature", "signatureTruncated"] {
            if let Some(value) = row.data.get(key) {
                item.field(key, value);
            }
        }
    }
    // A conditional argument used as evidence still has obligations. Carry
    // exact reads for them without recursively inlining the whole graph.
    let pins = row.links().iter().filter(|p| !independent || material(p));
    item.extend("links", pins.map(|pin| reference(db, pin, independent)));
    if !array(row.data, "modules").is_empty() {
        item.field("modules", &row.data["modules"]);
    }
    if !independent {
        diagnostics(&mut item, row);
    }
    if !scoped {
        return Some(item.finish());
    }

    if !row.data["witness"].is_null() {
        item.field("witness", &row.data["witness"]);
    }
    item.body(row.data, &["formal", "content"]);
    if view == View::Review
        || (view == View::Input
            && text(row.data, "formal").trim().is_empty()
            && text(row.data, "content").trim().is_empty())
    {
        item.body(row.data, &["title"]);
    }
    if row.state != State::Stale && row.kind == Kind::Program && row.data["preview"] != true {
        if independent {
            if crate::model::review_output(row.data).is_some() {
                item.body(&row.data["result"], &["output"]);
            }
        } else {
            item.body(row.output(), &["output", "error", "warning", "stderr"]);
        }
    }
    Some(item.finish())
}

// Each material pin already includes an exact read request. Inline a source
// only when its whole revision is available. Never substitute a newer head.
fn review_inputs(out: &mut Brief, db: &Index<'_>, focus: Row<'_>) {
    let mut seen = HashSet::new();
    for pin in focus.links().iter().filter(|l| material(l)) {
        let id = text(pin, "id");
        if id == db.root.id || !seen.insert(id) {
            continue;
        }
        let Some(row) =
            db.by_id.get(id).copied().filter(|row| {
                row.data["revision"] == pin["revision"] && row.data["preview"] != true
            })
        else {
            out.omit();
            continue;
        };
        let cap = out.left.saturating_sub(out.overhead("inputs"));
        let Some(input) = summary(db, row, View::Input, cap) else {
            out.omit();
            break;
        };
        out.push("inputs", input);
    }
}

fn navigation(out: &mut Brief, q: &Query, db: &Index<'_>, cursor: u64) {
    let mut browse = Query {
        op: crate::protocol::Op::Search,
        root: q.root.clone(),
        area: q.area.clone(),
        kind: q.kind.clone(),
        ..Query::default()
    };
    out.field("browseRequest", &browse.request());
    if out.data["changesTruncated"] == true {
        // The event feed is the only lossless continuation after overflow.
        return;
    }
    // When changes were summarized, allow replay from the incoming cursor.
    // Otherwise the same request waits for the next edit or job transition.
    let since = q.since.map_or(cursor, |n| n as u64);
    out.field("eventsRequest", &events_request(&db.root.data["id"], since));
    let mut next = q.request();
    next["since"] = json!(cursor);
    out.field("nextRequest", &next);
    if q.kind.is_none()
        && db
            .records
            .iter()
            .any(|r| r.kind == Kind::Proof && r.matches(q))
    {
        browse.kind = Some("proof".into());
        out.field("proofsRequest", &browse.request());
    }
}

fn objective(out: &mut Brief, db: &Index<'_>, q: &Query, focused: bool, cursor: u64) {
    let root = db.root.data;
    if !q.review && !focused && root["status"] == "open" {
        if root["revised"] == true {
            out.field("completion", &json!("The current target differs from the opening Lean statement. Only the original objective can resolve this investigation."));
        } else if root["completion"].is_string() {
            out.field("completion", &root["completion"]);
        } else {
            out.field("completion", &json!(crate::protocol::COMPLETION));
            if let Some(proof) = db
                .incoming(db.root.id)
                .iter()
                .map(|(proof, _)| proof)
                .filter(|proof| proof.data["finishRequest"].is_object())
                .max_by_key(|proof| proof.checked())
            {
                out.field("finishRequest", &proof.data["finishRequest"]);
            }
        }
    }
    if !text(root, "formal").is_empty() {
        out.field("target", &root["formal"]);
    }
    let title = text(root, "title");
    if root["revision"].as_i64().is_some_and(|rev| rev > 1) {
        let mut original = read_request(&root["id"], root);
        original["revision"] = json!(1);
        if q.review {
            original["review"] = json!(true);
        }
        out.field("originalRequest", &original);
    }
    if !title.is_empty() {
        let label = short(title, if q.budget() < 2048 { 40 } else { 150 });
        if title != label {
            out.omit();
        }
        out.field("objective", &json!(label));
    }
    if !q.review {
        out.within(out.left / 2, |o| navigation(o, q, db, cursor));
    }
    // Background material may use at most half the space left for a focus.
    out.within(if focused { out.left / 2 } else { out.left }, |out| {
        if !text(root, "content").is_empty() && root["content"] != out.data["objective"] {
            out.field("problem", &root["content"]);
        }
        let uses = array(root, "links").iter().filter(|l| l["rel"] == "uses");
        out.extend("targetInputs", uses.map(|pin| reference(db, pin, q.review)));
        if !array(root, "modules").is_empty() {
            out.field("modules", &root["modules"]);
        }
    });
}

fn overview(out: &mut Brief, db: &Index<'_>, q: &Query, focus: Row<'_>, events: &[Value]) {
    if focus.id == db.root.id {
        if q.id.is_some() || select::needs_attention(focus) {
            diagnostics(out, focus);
        }
        let solutions = select::solutions(db).map(|proof| {
            let mut next = read_request(&db.root.data["id"], proof.data);
            next["op"] = json!("export");
            json!({"id":proof.data["id"], "revision":proof.data["revision"],
                "status":proof.data["status"], "nextRequest":next})
        });
        out.within(out.left / 2, |o| o.extend("solutions", solutions));
    }
    let records = select::records(q, db, focus, events);
    let changes = records.changes.iter().map(|e| json!({
        "seq":e["seq"],"id":e["id"],"agent":e["agent"],"status":e["status"],"revision":e["revision"],
        "readRequest":read_request(&db.root.data["id"],e)
    }));
    out.within(out.left / 4, |o| o.extend("changes", changes));
    if !records.areas.is_empty() {
        out.field("areaCount", &json!(records.areas.len()));
        let link = |area: &str, count: usize| {
            json!({
                "area":area,"records":count,"contextRequest":{"op":"context","area":area,"root":db.root.data["id"]}
            })
        };
        // A single oversized name must not hide every smaller sibling.
        // A complete link needs the name twice, including in the request.
        let minimum = chars(&link("", 0));
        out.within(out.left / 2, |o| {
            for (name, count) in &records.areas {
                let room = o.left.saturating_sub(o.overhead("areas") + minimum) / 2;
                if room == 0 {
                    o.omit();
                    break;
                }
                if name.len() > room && name.chars().nth(room).is_some() {
                    o.omit();
                    continue;
                }
                o.push("areas", link(name, *count));
            }
        });
    }
    for (name, row) in records.evidence() {
        let room = out.left.saturating_sub(out.overhead(name));
        let cap = if q.detail { room } else { room.min(960) };
        if let Some(item) = summary(db, row, View::Neighbor, cap) {
            out.push(name, item);
        } else {
            out.omit();
            if room < 150 {
                break;
            }
        }
    }
}

fn dependent(root: &Value, r: Row<'_>, link: &Value) -> Value {
    json!({"id":r.id,"revision":r.data["revision"],"rel":link["rel"],"input":link["id"],
        "inputRevision":link["revision"],"status":r.data["status"],"readRequest":read_request(root,r.data)})
}

// Reserve the continuation before filling the page. Only changes to the
// selected dependency network should interrupt an agent reading it.
fn dependents(
    q: &Query,
    db: &Index<'_>,
    focus: Row<'_>,
    data: &mut Value,
) -> Result<Option<Value>> {
    let rows = db.downstream(focus);
    let direct = rows.iter().take_while(|(_, l)| l["id"] == focus.id).count();
    let unresolved = rows
        .iter()
        .filter(|(r, _)| {
            !matches!(
                r.status(),
                "replayed" | "refuted" | "checked" | "finished" | "saved"
            )
        })
        .count();
    let total = rows.len();
    data["impact"] = json!({"direct":direct,"downstream":total,"unresolved":unresolved});
    let paged = q.offset.is_some() || q.limit.is_some() || q.page_guard.is_some();
    let start = q.offset.unwrap_or(0).min(total);
    let root = &db.root.data["id"];
    let mut next = json!({"op":"context","root":root,"id":focus.id,"offset":0});
    if let Some(limit) = q.limit {
        next["limit"] = json!(limit);
    }
    if let Some(budget) = q.budget {
        next["budget"] = json!(budget);
    }
    let keys: Vec<_> = rows
        .iter()
        .map(|(r, l)| {
            (
                r.id,
                &r.data["revision"],
                r.status(),
                &l["id"],
                &l["revision"],
                &l["rel"],
            )
        })
        .collect();
    let guard = crate::digest(serde_json::to_vec(&(
        root,
        focus.id,
        &focus.data["revision"],
        keys,
    ))?);
    if q.page_guard.as_ref().is_some_and(|old| *old != guard) {
        return Ok(Some(
            json!({"root":root,"status":"changed","restartRequest":next}),
        ));
    }
    next["pageGuard"] = json!(guard);
    next["offset"] = json!(total);
    let mut page = if paged {
        json!({"root":root,"id":focus.id,"offset":start,"total":total,"dependents":[]})
    } else {
        std::mem::take(data)
    };
    let limit = if paged {
        q.limit.unwrap_or(100).min(100)
    } else {
        direct
    };
    if start < total {
        page["pageRequest"] = next;
    }
    let mut out =
        Brief::new(page, q.budget()).context("Increase budget to fit dependency navigation")?;
    let room = if paged { out.left } else { out.left / 4 };
    out.within(room, |o| {
        o.extend(
            "dependents",
            rows.into_iter()
                .skip(start)
                .take(limit)
                .map(|(r, l)| dependent(root, r, l)),
        )
    });
    let count = array(&out.data, "dependents").len();
    if start + count < total {
        ensure!(!paged || count > 0, "Increase budget to fit a dependent");
        out.data["pageRequest"]["offset"] = json!(start + count);
    } else {
        out.data.as_object_mut().unwrap().remove("pageRequest");
    }
    if paged {
        return Ok(Some(out.finish()));
    }
    *data = out.finish();
    Ok(None)
}

pub(super) fn context(q: &Query, db: &Index<'_>, events: &[Value]) -> Result<Value> {
    if q.review {
        q.id()
            .context("Select a record by id for independent review")?;
    }
    let root = db.root.data;
    let focus = db.focus(q)?;
    if let Some(revision) = q.revision {
        let id = q.id()?;
        ensure!(
            focus.data["revision"] == revision,
            "{id} changed since revision {revision}. Read the requested revision with {} or select the new head explicitly.",
            follow(&root["id"], &json!({"id":id,"revision":revision}), q.review)
        );
    }
    let focused = focus.id != db.root.id;
    let (older, events) = events.split_at(events.len().saturating_sub(super::CONTEXT_EVENTS));
    let overflow = !q.review
        && (q.detail || q.since.is_some())
        && older.last().is_some_and(|event| {
            event["seq"].as_i64().unwrap_or_default() > q.since.unwrap_or_default()
        });
    let cursor = events
        .last()
        .and_then(|e| e["seq"].as_u64())
        .unwrap_or(0)
        .max(q.since.unwrap_or(0) as u64);
    // A proof can refer to an older objective. Omit the new question from
    // independent review and point at the exact revision in that case.
    let historical = focus.links().iter().find(|p| {
        q.review && p["id"] == root["id"] && material(p) && p["revision"] != root["revision"]
    });
    let question = historical.unwrap_or(root);
    let mut data = json!({"root":root["id"],"revision":question["revision"],
        "readRequest":follow(&root["id"],focus.data,q.review)});
    if focused {
        data["objectiveRequest"] = follow(&root["id"], question, q.review);
        // Reserve a revision-bound focus even if the question fills the budget.
        data["focus"] = focus.identity();
        data["focus"]["truncated"] = json!(true);
    }
    if q.review {
        data["review"] = json!(true);
    } else {
        data["status"] = root["status"].clone();
        data["cursor"] = json!(cursor);
        if overflow {
            data["changesTruncated"] = json!(true);
            data["eventsRequest"] = events_request(&root["id"], q.since.unwrap_or_default() as u64);
        }
        if q.area.is_none() {
            data["total"] = json!(db.records.len());
        }
        for key in ["pinned", "validation", "revised"] {
            if !root[key].is_null() {
                data[key] = root[key].clone();
            }
        }
        if q.id.is_some()
            && let Some(page) = dependents(q, db, focus, &mut data)?
        {
            return Ok(page);
        }
    }

    let mut out =
        Brief::new(data, q.budget()).context("Increase budget to fit the requested identifiers")?;
    if overflow {
        out.omit();
    }
    if historical.is_some() {
        out.omit();
    } else {
        objective(&mut out, db, q, focused, cursor);
    }
    if focused {
        let view = if q.review { View::Review } else { View::Focus };
        let cap = out.left + chars(&out.data["focus"]);
        if let Some(item) = summary(db, focus, view, cap) {
            out.left = cap - chars(&item);
            out.data["focus"] = item;
        }
        if out.data["focus"]["truncated"] == true {
            out.omit();
        }
    }
    if q.review {
        review_inputs(&mut out, db, focus);
    } else {
        overview(&mut out, db, q, focus, events);
    }
    debug_assert!(chars(&out.data) <= q.budget());
    Ok(out.data)
}
