//! Deterministic context assembly. A review remains an author's opinion and
//! finite experimental evidence never promotes a mathematical claim.
use super::{
    Index, array, card, label, matches_filter, option, read_request, result, short, stale, text,
};
use crate::reading::{chars, prefix};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

fn negative(row: &Value) -> bool {
    let tag = text(row, "tag")
        .trim()
        .to_ascii_lowercase()
        .replace([' ', '-'], "_");
    matches!(
        tag.as_str(),
        "negative" | "gap" | "counterexample" | "dead_end" | "obstruction" | "blocked" | "failed"
    ) || array(row, "links")
        .iter()
        .any(|l| matches!(text(l, "rel"), "contradicts" | "blocks"))
}

fn group(row: &Value) -> &'static str {
    if stale(row) || matches!(text(row, "validation"), "repair" | "error" | "failed") {
        return "needsAttention";
    }
    match text(row, "status") {
        "repair" | "error" | "failed" | "interrupted" | "cancelled" | "conflict" | "blocked"
        | "timeout" | "limited" => return "needsAttention",
        "pending" | "running" | "queued" | "starting" | "checking" => return "active",
        _ => {}
    }
    // Keep reviews attached to their author and scope. Otherwise a recorded
    // failure matters more to a successor than the form in which it was saved.
    match text(row, "kind") {
        "review" => "reviews",
        _ if negative(row) => "negativeFindings",
        "handoff" => "handoffs",
        "proof" | "argument" => "alternatives",
        "experiment" => "experiments",
        "definition" => "definitions",
        "reference" => "references",
        "statement" if matches!(text(row, "status"), "replayed" | "refuted") => {
            "resolvedStatements"
        }
        "statement" => "openStatements",
        "approach" => "approaches",
        _ => "notes",
    }
}

// Only offer an application when each prerequisite has its own independent
// positive proof. The normal mutation path still checks these references
// at application time and Lean must check the resulting argument.
fn discharge(row: &Value, db: &Index<'_>) -> Option<Value> {
    if stale(row) || row["kind"] != "proof" || row["status"] != "conditional" {
        return None;
    }
    let mut proofs = vec![];
    for pin in array(row, "links")
        .iter()
        .filter(|l| l["rel"] == "requires")
    {
        let target = db.by_id.get(text(pin, "id"))?;
        if target["status"] != "replayed" || db.pin(pin)["stale"] == true {
            return None;
        }
        let proof_id = array(target, "proofs").iter().find(|p| {
            p.as_str()
                .and_then(|id| db.by_id.get(id))
                .is_some_and(|r| r["status"] == "replayed" && !stale(r))
        })?;
        proofs.push(proof_id);
    }
    (!proofs.is_empty()).then(|| {
        json!({
            "root":row["root"],"id":row["id"],"revision":row["revision"],
            "op":"discharge","with":proofs
        })
    })
}

fn summary(row: &Value, db: &Index<'_>, detail: bool) -> Value {
    let mut out = card(row);
    let size = if detail {
        1200
    } else if row["kind"] == "handoff" {
        800
    } else {
        260
    };
    let content = text(row, "content").trim();
    let formal = text(row, "formal").trim();
    if !formal.is_empty() {
        out["formal"] = json!(short(formal, size));
    }
    if !content.is_empty()
        && content != out["title"]
        && (detail || !matches!(text(row, "kind"), "proof" | "experiment" | "definition"))
    {
        out["content"] = json!(short(content, size));
    }
    if row["job"].is_object() {
        out["job"] = json!({"id":row["job"]["id"],"status":row["job"]["status"]});
    }
    if let Some(request) = discharge(row, db) {
        out["dischargeRequest"] = request;
    }
    if !array(row, "proofs").is_empty() {
        out["proofs"] = json!(array(row, "proofs").iter().take(4).collect::<Vec<_>>());
    }
    if !stale(row) && row["kind"] == "experiment" && result(row).is_object() {
        let run = result(row);
        for key in ["output", "error", "warning", "stderr"] {
            if !text(run, key).is_empty() {
                out[key] = json!(short(text(run, key), size));
            }
        }
    }
    if !stale(row) {
        let check = &row["check"];
        if !text(check, "error").is_empty() {
            out["error"] = json!(short(text(check, "error"), size));
        }
        for field in ["goals", "errors", "gaps"] {
            if let Some(first) = array(check, field).first() {
                let msg = first.as_str().unwrap_or_else(|| text(first, "text"));
                if !msg.is_empty() {
                    out[field] = json!([short(msg, size)]);
                }
            }
        }
        if check["verification"].is_object() {
            let v = &check["verification"];
            out["verification"] = json!({"mode":v["mode"],"root":v["root"],"theorem":v["theorem"]});
        }
    }
    let limit = if detail { 24 } else { 6 };
    let links = array(row, "links");
    let mut pins: Vec<_> = links.iter().collect();
    pins.sort_by_key(|l| match text(l, "rel") {
        "proves" | "refutes" => 0,
        "requires" => 1,
        "blocks" | "contradicts" | "reviews" => 2,
        "uses" | "input" => 3,
        _ => 4,
    });
    if !pins.is_empty() {
        let mut shown = vec![];
        for link in pins.into_iter().take(limit) {
            let mut pin = db.pin(link);
            if pin["pinned"] == true {
                pin["readRequest"] = read_request(&db.root["id"], link);
            } else if let Some(target) = db.by_id.get(text(link, "id")) {
                pin["status"] = target["status"].clone();
                // Give the successor one exact next read. A changed link still
                // retains its old pin, while the request inspects today's head.
                if shown.is_empty() && (row["kind"] == "handoff" || pin["stale"] == true) {
                    pin["readRequest"] = read_request(&db.root["id"], target);
                }
                if matches!(
                    text(link, "rel"),
                    "requires" | "blocks" | "contradicts" | "reviews"
                ) {
                    pin["title"] = json!(short(label(target), 80));
                }
            }
            shown.push(pin);
        }
        out["links"] = json!(shown);
        if links.len() > limit {
            out["linkCount"] = json!(links.len());
        }
    }
    out
}

// A detail request can include a long proof or program. Drop those bodies
// before dropping dependencies, goals, or the ability to navigate to the row.
fn fit(row: &Value, db: &Index<'_>, detail: bool, available: usize) -> (Value, bool) {
    let full = summary(row, db, detail);
    if chars(&full) <= available {
        return (full, false);
    }
    if detail {
        let brief = summary(row, db, false);
        if chars(&brief) <= available {
            return (brief, true);
        }
    }
    (card(row), true)
}

// One budget accounts for both fixed fields and list entries, including JSON
// escaping. A section's allowance leaves room for later evidence.
struct Brief {
    data: Value,
    left: usize,
}

impl Brief {
    fn section(&mut self, fraction: usize, write: impl FnOnce(&mut Self)) {
        let reserved = self.left - self.left / fraction;
        self.left -= reserved;
        write(self);
        self.left += reserved;
    }

    fn field(&mut self, name: &str, value: Value) {
        let cost = name.len() + 4 + chars(&value);
        if cost <= self.left {
            self.left -= cost;
            self.data[name] = value;
        } else {
            self.data["truncated"] = json!(true);
        }
    }

    fn overhead(&self, key: &str) -> usize {
        if self.data[key].is_array() {
            1
        } else {
            key.len() + 6
        }
    }

    fn push(&mut self, key: &str, item: Value) -> bool {
        let cost = self.overhead(key) + chars(&item);
        if cost > self.left {
            self.data["truncated"] = json!(true);
            return false;
        }
        self.left -= cost;
        if !self.data[key].is_array() {
            self.data[key] = json!([]);
        }
        self.data[key].as_array_mut().unwrap().push(item);
        true
    }

    fn goal(&mut self, root: &Value, detail: bool) {
        for (name, field) in [("target", "formal"), ("problem", "content")] {
            let value = text(root, field);
            if value.is_empty() || (name == "problem" && value == self.data["objective"]) {
                continue;
            }
            let room = (self.left / 3).saturating_sub(name.len() + 7);
            let (s, _) = prefix(value, room, if detail { 2400 } else { 640 });
            if s.len() < value.len() {
                self.data["truncated"] = json!(true);
                if !s.is_empty() {
                    self.field(name, json!(format!("{s}…")));
                }
            } else {
                self.field(name, json!(s));
            }
        }
    }

    fn inputs(&mut self, db: &Index<'_>) {
        for link in array(db.root, "links")
            .iter()
            .filter(|l| l["rel"] == "uses")
        {
            let mut pin = db.pin(link);
            if pin["pinned"] == true {
                pin["readRequest"] = read_request(&db.root["id"], link);
                if chars(&pin) + self.overhead("targetInputs") > self.left {
                    pin = db.pin(link);
                }
            }
            if !self.push("targetInputs", pin) {
                break;
            }
        }
        for name in array(db.root, "modules") {
            if !self.push("modules", name.clone()) {
                break;
            }
        }
    }

    fn solutions(&mut self, db: &Index<'_>) {
        // Never turn a conflict or a stale result into an export suggestion.
        let root = db.root;
        if !matches!(text(root, "status"), "replayed" | "refuted") {
            return;
        }
        for p in array(root, "proofs") {
            let Some(row) = p.as_str().and_then(|id| db.by_id.get(id)) else {
                continue;
            };
            if stale(row) || row["status"] != root["status"] {
                continue;
            }
            let mut request = read_request(&root["id"], row);
            if row["check"]["verification"]["freshReplay"] == true {
                request["op"] = json!("export");
            } else {
                request["op"] = json!("check");
                request["certify"] = json!(true);
            }
            let proof = json!({"id":row["id"],"revision":row["revision"],"status":row["status"],
                "nextRequest":request});
            if !self.push("solutions", proof) {
                break;
            }
        }
    }
}

#[derive(Default)]
struct Area<'a> {
    records: usize,
    agents: BTreeSet<&'a str>,
    approach: Option<&'a Value>,
    handoff: Option<&'a Value>,
}

// Heads arrive in revision insertion order. Show the most recently edited
// areas first, independent of how many records any one experiment produced.
// Authors describe these heads, not ownership or agent presence.
fn area_index(db: &Index<'_>, out: &mut Brief) {
    let mut groups = HashMap::new();
    let mut order = vec![];
    for row in db.records.iter().rev() {
        let name = text(row, "area");
        if name.trim().is_empty() || row["id"] == db.root["id"] {
            continue;
        }
        let area = groups.entry(name).or_insert_with(|| {
            order.push(name);
            Area::default()
        });
        area.records += 1;
        let author = text(row, "agent");
        if !author.is_empty() {
            area.agents.insert(author);
        }
        match text(row, "kind") {
            "approach" if area.approach.is_none() => area.approach = Some(row),
            "handoff" if area.handoff.is_none() => area.handoff = Some(row),
            _ => {}
        }
    }
    if !order.is_empty() {
        out.field("areaCount", json!(order.len()));
    }
    for name in order {
        let area = &groups[name];
        let mut entry = json!({
            "area":name, "records":area.records,
            "agents":area.agents.iter().take(4).collect::<Vec<_>>(),
            "contextRequest":{"op":"context","root":db.root["id"],"area":name}
        });
        if area.agents.len() > 4 {
            entry["agentCount"] = json!(area.agents.len());
        }
        for (key, record) in [("approach", area.approach), ("handoff", area.handoff)] {
            if let Some(row) = record {
                entry[key] = row["id"].clone();
            }
        }
        if !out.push("areas", entry) && out.left < 100 {
            break;
        }
    }
}

// Changes are an opt-in preview of the latest edit per matching record.
// The global events cursor still covers other areas and older events.
fn changes<'a>(
    brief: &mut Brief,
    db: &Index<'_>,
    q: &Value,
    events: &'a [Value],
    since: u64,
) -> HashSet<&'a str> {
    let mut changed = HashSet::new();
    if q.get("since").is_none() && q["detail"] != true {
        return changed;
    }
    if q.get("since").is_some() && brief.data["cursor"].as_u64().is_some_and(|n| n > since) {
        brief.field(
            "eventsRequest",
            json!({"root":db.root["id"],"op":"events","since":since}),
        );
    }
    brief.section(4, |out| {
        for event in events.iter().rev() {
            let id = text(event, "id");
            if event["seq"].as_u64().unwrap_or(0) <= since {
                break;
            }
            if !db.by_id.get(id).is_some_and(|row| matches_filter(q, row)) || !changed.insert(id) {
                continue;
            }
            if changed.len() <= 12 {
                let item = json!({"seq":event["seq"],"id":id,"agent":event["agent"],
                    "status":event["status"],"revision":event["revision"]});
                out.push("changes", item);
            }
        }
    });
    changed
}

// A direct prerequisite of the selected record beats unrelated activity.
// Show a mix of categories before allowing a busy worker to fill the budget.
fn evidence(brief: &mut Brief, db: &Index<'_>, q: &Value, focus: &Value, changed: &HashSet<&str>) {
    let nearby = (focus["id"] != db.root["id"]).then(|| db.distances(focus, 1, "all"));
    let mut first = HashSet::new();
    let mut groups = BTreeMap::new();
    for row in db.records.iter().rev() {
        if row["id"] == focus["id"] || row["id"] == db.root["id"] || !matches_filter(q, row) {
            continue;
        }
        let category = group(row);
        let id = text(row, "id");
        let direct = nearby.as_ref().is_some_and(|ids| ids.contains_key(id));
        let priority = match category {
            "handoffs" | "needsAttention" | "negativeFindings" => 0,
            "openStatements" | "reviews" | "alternatives" | "active" => 1,
            _ => 2,
        };
        let repeated = !first.insert((direct, category));
        let order = (repeated, !direct, priority, !changed.contains(id));
        let bucket = groups.entry(order).or_insert_with(Vec::new);
        // Even a minimal card has five required JSON properties. Avoid
        // retaining every candidate in a large, homogeneous investigation.
        if bucket.len() <= brief.left / 50 {
            bucket.push((category, row));
        } else {
            brief.data["truncated"] = json!(true);
        }
    }
    for (category, row) in groups.into_values().flatten() {
        if brief.left < 90 {
            brief.data["truncated"] = json!(true);
            break;
        }
        let room = brief.left.saturating_sub(brief.overhead(category));
        let (selected, clipped) = fit(row, db, q["detail"] == true, room);
        if clipped {
            brief.data["truncated"] = json!(true);
        }
        brief.push(category, selected);
    }
}

pub(super) fn context(q: &Value, db: &Index<'_>, events: &[Value]) -> Result<Value> {
    let budget = crate::reading::budget(q)?;
    let since = option(q, "since", 0, 0, usize::MAX)? as u64;
    let detail = q["detail"] == true;
    let focus = db.focus(q)?;
    let root = db.root;
    let cursor = events
        .last()
        .and_then(|e| e["seq"].as_u64())
        .unwrap_or(0)
        .max(since);
    let objective = label(root);
    let title = short(objective, 150);
    let mut data = json!({
        "root":root["id"], "revision":root["revision"], "status":root["status"],
        "objective":title, "cursor":cursor, "total":db.records.len(),
        "truncated":title != objective, "readRequest":read_request(&root["id"],focus),
    });
    for name in ["pinned", "validation"] {
        if !root[name].is_null() {
            data[name] = root[name].clone();
        }
    }
    if focus["id"] != root["id"] {
        data["focus"] =
            json!({"id":focus["id"],"revision":focus["revision"],"status":focus["status"]});
    }
    if chars(&data) > budget * 2 / 3 {
        data["objective"] = json!(short(objective, 40));
        data["truncated"] = json!(true);
    }
    let used = chars(&data);
    ensure!(
        used <= budget,
        "Increase budget to fit the requested identifiers"
    );
    let mut out = Brief {
        data,
        left: budget - used,
    };
    let mut next = json!({"root":root["id"],"op":"context","since":cursor});
    let mut browse = json!({"root":root["id"],"op":"search"});
    let mut overview = focus["id"] == root["id"];
    for key in ["id", "area", "kind", "role", "budget", "detail"] {
        if !q[key].is_null() {
            next[key] = q[key].clone();
            if matches!(key, "area" | "kind" | "role") {
                browse[key] = q[key].clone();
                overview = false;
            }
        }
    }
    out.section(2, |out| {
        out.field("nextRequest", next);
        if db.records.len() > 1 {
            out.field("browseRequest", browse);
        }
    });
    out.goal(root, detail);
    out.section(3, |out| out.inputs(db));
    if focus["id"] != root["id"] {
        let room = out.left + chars(&out.data["focus"]);
        let (selected, clipped) = fit(focus, db, detail, room);
        if clipped {
            out.data["truncated"] = json!(true);
        }
        if chars(&selected) <= room {
            out.left = room - chars(&selected);
            out.data["focus"] = selected;
        }
    }
    out.section(2, |out| out.solutions(db));
    let changed = changes(&mut out, db, q, events, since);
    if overview {
        // Keep every line of inquiry reachable before duplicating its notes.
        // Reserve at least half the remaining space for actual evidence.
        out.section(2, |out| area_index(db, out));
    }
    evidence(&mut out, db, q, focus, &changed);
    if since == 0 && overview && out.data["areas"].is_null() && out.data["truncated"] == false {
        out.field("organization", json!("Share this root. Use one area per approach and one handoff per area with a finding, obstacle and next step."));
    }
    debug_assert!(chars(&out.data) <= budget);
    Ok(out.data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas_link_to_shared_work_in_order_of_last_edit() -> Result<()> {
        let rows = [
            json!({"id":"r","kind":"problem","title":"Squares","status":"open","area":"Root"}),
            json!({"id":"@1","kind":"approach","area":"Parity","agent":"lead"}),
            json!({"id":"@2","kind":"handoff","area":"Parity","agent":"lab"}),
            json!({"id":"@3","kind":"handoff","area":"Bounds","agent":"lead"}),
            json!({"id":"@4","kind":"handoff","area":"Parity","agent":"lab","status":"stale"}),
            json!({"id":"@5","kind":"note","agent":"guest"}),
        ];
        let request = json!({"root":"r"});
        let db = Index::new(&request, &rows)?;
        let overview = context(&request, &db, &[])?;
        assert_eq!(array(&overview, "areas").len(), 2);
        let parity = &overview["areas"][0];
        assert_eq!(parity["area"], "Parity");
        assert_eq!(parity["records"], 3);
        assert_eq!(parity["agents"], json!(["lab", "lead"]));
        assert_eq!(parity["approach"], "@1");
        assert_eq!(parity["handoff"], "@4");
        assert_eq!(overview["areas"][1]["area"], "Bounds");
        assert_eq!(
            parity["contextRequest"],
            json!({"op":"context","root":"r","area":"Parity"})
        );
        let focused = context(&parity["contextRequest"], &db, &[])?;
        assert!(focused["areas"].is_null());
        assert_eq!(focused["needsAttention"][0]["id"], "@4");
        assert_eq!(array(&focused, "handoffs").len(), 1);
        assert_eq!(focused["handoffs"][0]["id"], "@2");
        assert_eq!(focused["nextRequest"]["area"], "Parity");
        Ok(())
    }

    #[test]
    fn area_previews_respect_budgets_and_keep_exact_filter_names() -> Result<()> {
        let mut rows = vec![json!({"id":"root","kind":"problem","title":"Squares"})];
        for n in 1..=50 {
            rows.push(json!({"id":format!("@{n}"),"kind":"approach",
                "area":format!("雪\n\" {n}"),"agent":"lab","title":"One direction"}));
        }
        let mut q = json!({"root":"root"});
        let db = Index::new(&q, &rows)?;
        for budget in [1024, 2048, 4096, 8192] {
            q["budget"] = json!(budget);
            let out = context(&q, &db, &[])?;
            assert!(chars(&out) <= budget);
            assert_eq!(out["truncated"], true);
            assert!(!array(&out, "approaches").is_empty());
            if budget >= 2048 {
                assert_eq!(out["areas"][0]["contextRequest"]["area"], rows[50]["area"]);
            }
        }
        Ok(())
    }
}
