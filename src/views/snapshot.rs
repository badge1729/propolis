//! The desktop follows the same records and directed pins as the agent.
//! Full source, output and receipts are fetched only for the open revision.
use super::{Index, Row, State, text};
use crate::model::archived;
use serde_json::{Value, json};

fn summary(db: &Index<'_>, row: Row<'_>) -> Value {
    let mut out = row.card();
    // Avoid conflating different authors, areas or titles after clipping.
    for key in ["title", "area", "agent", "sequence", "updated"] {
        if !row.data[key].is_null() && row.data[key] != "" {
            out[key] = row.data[key].clone();
        }
    }
    out["links"] = Value::Array(row.links().iter().map(|l| db.pin(l)).collect());
    if out["kind"] == "statement" {
        out["dependents"] = json!(db.direct_count(row));
    }
    if row.id == db.root.id {
        for key in ["proofs", "revised"] {
            if let Some(value) = row.data.get(key) {
                out[key] = value.clone();
            }
        }
    }
    if let Some(job) = row.job() {
        out["job"] = job;
    }
    if let Some(trace) = row.data.get("proofTrace") {
        out["proofTrace"] = trace.clone();
    }
    if row.data["certified"] == true {
        out["certified"] = json!(true);
    }
    if archived(row.data) {
        out["archived"] = json!(true);
    }
    if !text(row.output(), "warning").is_empty() {
        out["warning"] = json!(true);
    }
    out
}

pub(super) fn snapshot(db: &Index<'_>, events: &[Value]) -> Value {
    let mut records = Vec::with_capacity(db.records.len());
    let mut pending = 0;
    let mut updated = text(db.root.data, "updated");
    for &row in &db.records {
        updated = updated.max(text(row.data, "updated"));
        if row.state == State::Active {
            pending += 1;
        }
        records.push(summary(db, row));
    }
    let mut out = json!({
        "format":"propolis/4", "root":db.root.id, "objective":db.root.label(),
        "updated":updated, "pending":pending, "events":events,
    });
    out["records"] = Value::Array(records);
    out
}
