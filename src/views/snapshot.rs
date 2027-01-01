//! The desktop follows the same records and directed pins as the agent.
//! Full source, output and receipts are fetched only for the open revision.
use super::{Index, Row, State};

use serde_json::{Value, json};

pub(super) fn summary(row: Row<'_>) -> Value {
    let mut out = row.card();
    out["statusGroup"] = json!(row.group());
    // Avoid conflating different authors, areas or titles after clipping.
    for (key, value) in [
        ("title", &row.record.title),
        ("area", &row.record.area),
        ("agent", &row.record.agent),
        ("updated", &row.record.updated),
    ] {
        if !value.is_empty() {
            out[key] = value.as_str().into();
        }
    }
    if let Some(job) = row.job() {
        out["job"] = job;
    }
    if let Some(trace) = &row.facts.trace {
        out["proofTrace"] = trace.clone();
    }
    if row.facts.certified == Some(true) {
        out["certified"] = json!(true);
    }
    if row.warning() {
        out["warning"] = json!(true);
    }
    out
}

pub(super) fn snapshot(db: &Index<'_>, events: &[crate::store::Event]) -> Value {
    let mut records = Vec::with_capacity(db.records.len());
    let mut pending = 0;
    let mut updated = &db.root.record.updated;
    for row in db.records {
        updated = updated.max(&row.record.updated);
        if matches!(row.facts.state, State::Active(_)) {
            pending += 1;
        }
        let mut out = summary(row);
        out["links"] = Value::Array(row.links().iter().map(|l| db.pin(row, l)).collect());
        if matches!(row.kind(), crate::Kind::Statement | crate::Kind::Problem) {
            out["dependents"] = json!(db.direct_count(row));
        }
        if row.id() == db.root.id() {
            if !row.facts.proofs.is_empty() {
                out["proofs"] = json!(row.facts.proofs);
            }
            if row.facts.revised {
                out["revised"] = true.into();
            }
        }
        records.push(out);
    }
    let mut out = json!({
        "format":"propolis/4", "root":db.root.id(), "objective":db.root.label(),
        "updated":updated, "pending":pending, "events":events,
    });
    out["records"] = Value::Array(records);
    out
}
