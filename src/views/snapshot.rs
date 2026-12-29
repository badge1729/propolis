//! Convert canonical research objects to the original read-only WebView model.
use super::{Index, archived, array, label, result, stale, text};
use serde_json::{Value, json};

fn object(db: &Index<'_>, row: &Value) -> Value {
    let mut out = json!({
        "type":row["kind"], "id":row["id"], "title":label(row),
        "revision":row["revision"], "version":row["version"],
        "agent":row["agent"], "area":text(row,"area"), "updated":row["updated"],
        "status":row["status"], "stale":stale(row), "content":text(row,"content"),
        "imports":array(row,"modules"),
    });
    let mut from = Vec::new();
    for link in array(row, "links") {
        let pin = db.pin(link);
        if matches!(text(link, "rel"), "proves" | "refutes") {
            out["conclusion"] = pin;
        } else {
            from.push(pin);
        }
    }
    out["from"] = Value::Array(from);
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

// Reverse conclusion edges for the map and select the strongest current
// draft in the same pass. A stale attempt stays visible as a separate file.
fn notebook(db: &Index<'_>, row: &Value, mut book: Value) -> Value {
    book["goal"] = book["title"].clone();
    book["research"] = json!(text(row, "formal"));
    book["lab"] = db.root["id"].clone();
    book["definitions"] = Value::Array(
        array(&book, "from")
            .iter()
            .filter(|pin| pin["rel"] == "uses")
            .cloned()
            .collect(),
    );

    let mut proofs = Vec::new();
    let mut rank = 0;
    let mut draft = None;
    for &(attempt, link) in db.incoming(text(row, "id")) {
        let rel = text(link, "rel");
        if !matches!(rel, "proves" | "refutes") {
            continue;
        }
        let invalid = stale(attempt) || db.pin(link)["stale"] == true;
        let mut role = "attempted_by";
        if !invalid && attempt["kind"] == "proof" {
            let (score, relation) = match (text(attempt, "status"), rel) {
                ("replayed", "proves") => (3, "proved_by"),
                ("refuted", "refutes") => (3, "refuted_by"),
                ("conditional", _) => (2, "attempted_by"),
                _ => (1, "attempted_by"),
            };
            role = relation;
            if score >= rank {
                rank = score;
                draft = Some(attempt);
            }
        }
        proofs.push(json!({
            "id":attempt["id"], "revision":attempt["revision"], "version":attempt["version"],
            "rel":role, "stale":invalid
        }));
    }
    book["from"]
        .as_array_mut()
        .unwrap()
        .extend_from_slice(&proofs);
    book["proofs"] = Value::Array(proofs);
    book["draft"] = json!(draft.map_or("", |proof| text(proof, "content")));
    if let Some(proof) = draft {
        book["draftId"] = proof["id"].clone();
        book["draftAgent"] = proof["agent"].clone();
    }
    book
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
            "statement" | "problem" => notebooks.push(notebook(db, row, value)),
            kind => {
                value["kind"] = json!(match kind {
                    "definition" | "proof" => "lean",
                    "artifact" => "artifact",
                    "experiment" => text(row, "language"),
                    _ => "text",
                });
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
    // Move the arrays. Serializing them through json! would duplicate the
    // contents of every document, diagnostic and experiment in memory.
    let mut out = json!({
        "format":"propolis/2", "root":db.root["id"], "active":db.root["id"],
        "objective":label(db.root), "target":text(db.root,"formal"),
        "agent":db.root["agent"],"updated":updated, "pending":pending,
        "checks":{},
    });
    out["items"] = Value::Array(items);
    out["notebooks"] = Value::Array(notebooks);
    out["events"] = Value::Array(activity);
    out
}
