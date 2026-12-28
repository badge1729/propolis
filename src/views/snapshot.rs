//! Convert canonical research objects to the original read-only WebView model.
use super::{Index, archived, array, label, result, stale, text};
use serde_json::{Value, json};

fn proof_for<'a>(db: &Index<'a>, target: &Value) -> Option<&'a Value> {
    // Prefer a complete argument for this exact target. Include unresolved
    // alternatives as independent documents instead of losing draft work.
    db.incoming(text(target, "id"))
        .iter()
        .filter(|(r, l)| {
            r["kind"] == "proof"
                && !stale(r)
                && matches!(text(l, "rel"), "proves" | "refutes")
                && db.pin(l)["stale"] != true
        })
        .map(|(r, _)| *r)
        .max_by_key(|r| match text(r, "status") {
            "replayed" | "refuted" => 3,
            "conditional" => 2,
            _ => 1,
        })
}

fn object(db: &Index<'_>, row: &Value) -> Value {
    let mut out = json!({
        "type":row["kind"], "id":row["id"], "title":label(row),
        "revision":row["revision"], "version":row["version"],
        "agent":row["agent"], "area":text(row,"area"), "updated":row["updated"],
        "status":row["status"], "stale":stale(row), "content":text(row,"content"),
        "from":array(row,"links").iter().map(|l|db.pin(l)).collect::<Vec<_>>(),
        "imports":array(row,"modules"),
    });
    for key in ["scope", "tag", "name", "sequence", "previouslyChecked"] {
        if !row[key].is_null() && row[key] != "" {
            out[key] = row[key].clone();
        }
    }
    if row["job"].is_object() {
        out["jobStage"] = row["job"]["status"].clone();
        out["jobId"] = row["job"]["id"].clone();
    }
    if !stale(row) && row["check"].is_object() {
        // The combined proof and environment can dwarf every other part of
        // the snapshot. The renderer only needs diagnostics and timing.
        let mut check = json!({"revision":row["revision"]});
        for key in [
            "status",
            "error",
            "errors",
            "goals",
            "gaps",
            "warnings",
            "info",
            "exports",
            "elapsedMs",
            "reason",
            "verification",
        ] {
            if !row["check"][key].is_null() {
                check[key] = row["check"][key].clone();
            }
        }
        if let Some(error) = row["check"]["error"].as_str() {
            check["reason"] = json!(error);
        }
        out["check"] = check;
    }
    if result(row).is_object() {
        out["result"] = result(row).clone();
        if archived(row) {
            out["archived"] = json!(true);
        }
    }
    out
}

pub(super) fn snapshot(db: &Index<'_>, events: &[Value]) -> Value {
    let mut items = vec![];
    let mut notebooks = vec![];
    let mut pending = 0;
    let mut updated = text(db.root, "updated");
    for row in db.records {
        updated = updated.max(text(row, "updated"));
        let mut value = object(db, row);
        if matches!(
            text(row, "status"),
            "pending" | "queued" | "running" | "starting" | "checking"
        ) {
            pending += 1;
        }
        match text(row, "kind") {
            "statement" | "problem" => {
                value["goal"] = json!(label(row));
                value["research"] = json!(text(row, "formal"));
                value["lab"] = db.root["id"].clone();
                value["draft"] = json!("");
                value["definitions"] = json!(
                    array(&value, "from")
                        .iter()
                        .filter(|l| l["rel"] == "uses")
                        .collect::<Vec<_>>()
                );
                let mut proofs = vec![];
                // Reverse the conclusion edges only in this projection. This
                // puts the statement above alternative proofs in the map.
                for (attempt, link) in db.incoming(text(row, "id")) {
                    if matches!(text(link, "rel"), "proves" | "refutes") {
                        let invalid = stale(attempt) || db.pin(link)["stale"] == true;
                        let role = match (
                            invalid,
                            text(attempt, "kind"),
                            text(attempt, "status"),
                            text(link, "rel"),
                        ) {
                            (false, "proof", "replayed", "proves") => "proved_by",
                            (false, "proof", "refuted", "refutes") => "refuted_by",
                            _ => "attempted_by",
                        };
                        proofs.push(json!({"id":attempt["id"],"revision":attempt["revision"],"version":attempt["version"],"rel":role,"stale":invalid}));
                    }
                }
                value["from"]
                    .as_array_mut()
                    .unwrap()
                    .extend(proofs.iter().cloned());
                value["proofs"] = json!(proofs);
                if let Some(proof) = proof_for(db, row) {
                    value["draft"] = json!(text(proof, "content"));
                    value["draftId"] = proof["id"].clone();
                    value["draftAgent"] = proof["agent"].clone();
                }
                notebooks.push(value);
            }
            kind => {
                if let Some(target) = array(row, "links")
                    .iter()
                    .find(|l| matches!(text(l, "rel"), "proves" | "refutes"))
                {
                    value["conclusion"] = db.pin(target);
                }
                value["kind"] = json!(match kind {
                    "definition" | "proof" => "lean",
                    "artifact" => "artifact",
                    "experiment" => text(row, "language"),
                    _ => "text",
                });
                value["from"]
                    .as_array_mut()
                    .unwrap()
                    .retain(|p| !matches!(text(p, "rel"), "proves" | "refutes"));
                items.push(value);
            }
        }
    }
    // Reproduce the old activity stream field names, preserving event IDs.
    let activity: Vec<_> = events
        .iter()
        .map(|e| {
            let mut event = e.clone();
            event["at"] = e["updated"].clone();
            event
        })
        .collect();
    json!({
        "format":"propolis/2", "root":db.root["id"], "active":db.root["id"],
        "objective":label(db.root), "target":text(db.root,"formal"),
        "agent":db.root["agent"],"updated":updated, "pending":pending,
        "items":items, "notebooks":notebooks, "checks":{}, "events":activity,
    })
}
