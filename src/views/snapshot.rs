//! The desktop follows the same records and directed pins as the agent.
//! Full source, output and receipts are fetched only for the open revision.
use super::{Index, Row, State, text};

use serde_json::{Value, json};

pub(super) fn summary(row: Row<'_>) -> Value {
    let mut out = row.card();
    out["statusGroup"] = json!(row.group());
    // Avoid conflating different authors, areas or titles after clipping.
    for key in ["title", "area", "agent", "sequence", "updated"] {
        if !row.data[key].is_null() && row.data[key] != "" {
            out[key] = row.data[key].clone();
        }
    }
    if let Some(job) = row.job() {
        out["job"] = job;
    }
    if let Some(trace) = row.data.get("proofTrace") {
        out["proofTrace"] = trace.clone();
    }
    if row.facts.certified == Some(true) {
        out["certified"] = json!(true);
    }
    if row.facts.warning {
        out["warning"] = json!(true);
    }
    out
}

pub(super) fn snapshot(db: &Index<'_>, events: &[crate::store::Event]) -> Value {
    let mut records = Vec::with_capacity(db.records.len());
    let mut pending = 0;
    let mut updated = text(db.root.data, "updated");
    for &row in &db.records {
        updated = updated.max(text(row.data, "updated"));
        if row.state == State::Active {
            pending += 1;
        }
        let mut out = summary(row);
        out["links"] = Value::Array(row.links().iter().map(|l| db.pin(l)).collect());
        if matches!(row.kind, crate::Kind::Statement | crate::Kind::Problem) {
            out["dependents"] = json!(db.direct_count(row));
        }
        if row.id == db.root.id {
            for key in ["proofs", "revised"] {
                if let Some(value) = row.data.get(key) {
                    out[key] = value.clone();
                }
            }
        }
        records.push(out);
    }
    let mut out = json!({
        "format":"propolis/4", "root":db.root.id, "objective":db.root.label(),
        "updated":updated, "pending":pending, "events":events,
    });
    out["records"] = Value::Array(records);
    out
}
