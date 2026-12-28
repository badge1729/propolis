//! Deterministic context assembly. A review remains an author's opinion and
//! finite experimental evidence never promotes a mathematical claim.
use super::{
    Index, array, card, label, matches_filter, option, read_request, result, short, stale, text,
};
use crate::reading::{chars, prefix};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};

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
    if stale(row)
        || matches!(text(row, "validation"), "repair" | "error" | "failed")
        || matches!(
            text(row, "status"),
            "repair"
                | "error"
                | "failed"
                | "interrupted"
                | "cancelled"
                | "conflict"
                | "blocked"
                | "timeout"
                | "limited"
        )
    {
        return "needsAttention";
    }
    if matches!(
        text(row, "status"),
        "pending" | "running" | "queued" | "starting" | "checking"
    ) {
        return "active";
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
    if row["kind"] == "experiment" && result(row).is_object() {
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

// Existing arrays need one comma. Starting an array adds ,"key":[].
fn overhead(out: &Value, key: &str) -> usize {
    if out[key].is_array() {
        1
    } else {
        key.len() + 6
    }
}

fn include(out: &mut Value, key: &str, v: Value, remaining: &mut usize) -> bool {
    let cost = chars(&v) + overhead(out, key);
    if cost > *remaining {
        return false;
    }
    *remaining -= cost;
    if out[key].is_null() {
        out[key] = json!([]);
    }
    out[key].as_array_mut().unwrap().push(v);
    true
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
fn area_index(db: &Index<'_>, out: &mut Value, remaining: &mut usize) {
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
    // Keep the majority of the budget for evidence, warnings and next steps.
    let before = *remaining / 5;
    let mut space = before;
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
        if !include(out, "areas", entry, &mut space) {
            out["truncated"] = json!(true);
            if space < 100 {
                break;
            }
        }
    }
    *remaining -= before - space;
}

pub(super) fn context(q: &Value, db: &Index<'_>, events: &[Value]) -> Result<Value> {
    let budget = option(q, "budget", 8192, 1024, 131072)?;
    let since = option(q, "since", 0, 0, usize::MAX)?;
    let detail = q["detail"] == true;
    let focus = db.focus(q)?;
    let root = db.root;
    // A cursor shared across investigations can be more recent than any
    // event in this one. Never rewind a reader that is already caught up.
    let cursor = events
        .last()
        .and_then(|e| e["seq"].as_u64())
        .unwrap_or(0)
        .max(since as u64);
    let objective = label(root);
    let title = short(objective, 150);
    let mut out = json!({
        "root":root["id"], "revision":root["revision"], "status":root["status"],
        "objective":title, "cursor":cursor, "total":db.records.len(),
        "truncated":title != objective, "focus":{"id":focus["id"],"revision":focus["revision"],"status":focus["status"]},
        "readRequest":read_request(&root["id"],focus),
        "nextRequest":{"root":root["id"],"op":"context","since":cursor},
    });
    for key in ["pinned", "validation"] {
        if !root[key].is_null() {
            out[key] = root[key].clone();
        }
    }
    if db.records.len() > 1 {
        out["browseRequest"] = json!({"root":root["id"],"op":"search"});
    }
    if focus["id"] != root["id"] {
        out["nextRequest"]["id"] = focus["id"].clone();
    }
    for key in ["area", "kind", "role", "budget", "detail"] {
        if !q[key].is_null() {
            out["nextRequest"][key] = q[key].clone();
            if matches!(key, "area" | "kind" | "role") && out["browseRequest"].is_object() {
                out["browseRequest"][key] = q[key].clone();
            }
        }
    }
    if chars(&out) > budget * 2 / 3 {
        out["objective"] = json!(short(objective, 40));
        out.as_object_mut().unwrap().remove("browseRequest");
        if chars(&out) > budget * 2 / 3 {
            out.as_object_mut().unwrap().remove("nextRequest");
        }
        out["truncated"] = json!(true);
    }
    let used = chars(&out);
    ensure!(
        used <= budget,
        "Increase budget to fit the requested identifiers"
    );
    let mut remaining = budget - used;
    for (key, val) in [
        ("target", text(root, "formal")),
        ("problem", text(root, "content")),
    ] {
        if val.is_empty() || (key == "problem" && val == out["objective"]) {
            continue;
        }
        // Keep room for the key, quotes, and a possible ellipsis. Limit
        // escaped text by its actual cost instead of halving it repeatedly.
        let room = (remaining / 3).saturating_sub(key.len() + 7);
        let (s, _) = prefix(val, room, if detail { 2400 } else { 640 });
        if s.len() < val.len() {
            out["truncated"] = json!(true);
        }
        if !s.is_empty() {
            out[key] = if s.len() < val.len() {
                json!(format!("{s}…"))
            } else {
                json!(s)
            };
            remaining -= chars(&out[key]) + key.len() + 4;
        }
    }
    // Preserve fixed input identities, including historical revisions. A
    // large module list must never crowd out the objective or the focus.
    let mut inputs_budget = remaining / 3;
    let before = inputs_budget;
    for l in array(root, "links").iter().filter(|l| l["rel"] == "uses") {
        let mut pin = db.pin(l);
        if pin["pinned"] == true {
            pin["readRequest"] = read_request(&root["id"], l);
            if include(&mut out, "targetInputs", pin, &mut inputs_budget) {
                continue;
            }
            pin = db.pin(l);
        }
        if !include(&mut out, "targetInputs", pin, &mut inputs_budget) {
            out["truncated"] = json!(true);
            break;
        }
    }
    for name in array(root, "modules") {
        if !include(&mut out, "modules", name.clone(), &mut inputs_budget) {
            out["truncated"] = json!(true);
            break;
        }
    }
    remaining -= before - inputs_budget;
    if focus["id"] != root["id"] {
        let allowed = remaining + chars(&out["focus"]);
        let (selected, clipped) = fit(focus, db, detail, allowed);
        let cost = chars(&selected);
        if clipped {
            out["truncated"] = json!(true);
        }
        if cost <= allowed {
            out["focus"] = selected;
            remaining = allowed - cost;
        }
    }
    for p in array(root, "proofs") {
        let Some(row) = p.as_str().and_then(|id| db.by_id.get(id)) else {
            continue;
        };
        // Conflicting conclusions require inspection, never an automatic
        // recommendation to export whichever proof happened to arrive last.
        if stale(row)
            || row["status"] != root["status"]
            || !matches!(text(row, "status"), "replayed" | "refuted")
        {
            continue;
        }
        let verified = row["check"]["verification"]["freshReplay"] == true;
        let proof = json!({"id":row["id"],"revision":row["revision"],"status":row["status"],
            "nextRequest":{"op":if verified {"export"} else {"certify"},"root":root["id"],
                           "id":row["id"],"revision":row["revision"]}});
        if remaining < budget / 2 || !include(&mut out, "solutions", proof, &mut remaining) {
            out["truncated"] = json!(true);
            break;
        }
    }
    let after = events
        .iter()
        .filter(|e| e["seq"].as_u64().unwrap_or(0) > since as u64);
    // Event previews only. Object status is always taken from the current
    // snapshot even when the event concerned a different revision.
    let recent: HashSet<_> = after.clone().map(|e| text(e, "id")).collect();
    if since > 0 && !recent.is_empty() {
        // A context preview may span only the last forty event records;
        // provide a lossless cursor from the caller's original position.
        let request = json!({"root":root["id"],"op":"events","since":since});
        let cost = chars(&request) + "eventsRequest".len() + 4;
        if cost <= remaining {
            out["eventsRequest"] = request;
            remaining -= cost;
        }
    }
    let mut changes_budget = remaining / 4;
    for e in after.rev().take(if since > 0 { 12 } else { 3 }) {
        let event = json!({"seq":e["seq"],"id":e["id"],"agent":e["agent"],"status":e["status"],"revision":e["revision"]});
        let before = changes_budget;
        if !include(&mut out, "changes", event, &mut changes_budget) {
            break;
        }
        remaining -= before - changes_budget;
    }

    if focus["id"] == root["id"]
        && ["area", "role", "kind"]
            .iter()
            .all(|k| text(q, k).is_empty())
    {
        area_index(db, &mut out, &mut remaining);
    }
    let distance = db.distances(focus, 2, "all");
    let mut candidates = vec![];
    for row in db.records.iter().rev() {
        if row["id"] == focus["id"] || row["id"] == root["id"] || !matches_filter(q, row) {
            continue;
        }
        let id = text(row, "id");
        let category = group(row);
        let mut score = match category {
            "handoffs" => 50,
            "alternatives" | "negativeFindings" | "needsAttention" => 30,
            "resolvedStatements" | "active" | "reviews" => 26,
            "openStatements" | "approaches" => 22,
            _ => 12,
        };
        score += match distance.get(id) {
            Some(1) => 42,
            Some(2) => 22,
            _ => 0,
        };
        if !text(focus, "area").is_empty() && focus["area"] == row["area"] {
            score += 10;
        }
        if recent.contains(id) {
            score += if since > 0 { 70 } else { 8 };
        }
        candidates.push((score, category, row));
    }
    // Prioritize direct dependencies, but preserve a mix of evidence instead
    // of filling a handoff with one large batch of homogeneous updates.
    candidates.sort_by_key(|(score, _, _)| std::cmp::Reverse(*score));
    let mut counts = HashMap::new();
    for (score, category, _) in &mut candidates {
        let count = counts.entry(*category).or_insert(0);
        *score -= (*count).min(6) * 12;
        *count += 1;
    }
    candidates.sort_by_key(|(score, _, _)| std::cmp::Reverse(*score));
    for (_, category, row) in candidates {
        if remaining < 90 {
            out["truncated"] = json!(true);
            break;
        }
        let available = remaining.saturating_sub(overhead(&out, category));
        let (selected, clipped) = fit(row, db, detail, available);
        if !include(&mut out, category, selected, &mut remaining) || clipped {
            out["truncated"] = json!(true);
        }
    }
    // A first resume of an older, unfiled investigation bypasses the empty
    // project's guide. Use spare space only, after the mathematical context.
    if since == 0
        && focus["id"] == root["id"]
        && out["areas"].is_null()
        && ["area", "role", "kind"]
            .iter()
            .all(|k| text(q, k).is_empty())
        && db
            .records
            .iter()
            .all(|row| text(row, "area").trim().is_empty())
    {
        let hint = json!(
            "Share this root. Give each contributor a stable agent name. Use a short title and a shared area for each approach, link related work and update a handoff with the finding, obstacle and next step."
        );
        if chars(&hint) + "organization".len() + 4 <= remaining {
            out["organization"] = hint;
        }
    }
    debug_assert!(chars(&out) <= budget);
    Ok(out)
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
