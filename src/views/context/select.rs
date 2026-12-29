//! Decide which records belong in a context before allocating space to them.
use super::{Index, Kind, Query, Row, State, array, text};
use crate::model::area;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

pub(super) fn needs_attention(row: Row<'_>) -> bool {
    let status = row.status();
    row.state == State::Stale
        || matches!(text(row.data, "validation"), "repair" | "error" | "failed")
        || matches!(
            status,
            "repair" | "error" | "failed" | "conflict" | "blocked"
        )
        || matches!(status, "interrupted" | "cancelled" | "timeout" | "limited")
}

type Entry<'a> = (&'static str, Row<'a>);

fn group(row: Row<'_>) -> (&'static str, u8) {
    if needs_attention(row) {
        return ("needsAttention", 0);
    }
    if row.state == State::Active {
        return ("active", 1);
    }
    match row.kind {
        Kind::Statement if matches!(row.status(), "replayed" | "refuted") => {
            ("resolvedStatements", 1)
        }
        Kind::Statement => ("openStatements", 0),
        Kind::Proof | Kind::Argument => ("alternatives", 1),
        _ if row.data["tag"] == "counterexample" => ("negativeFindings", 0),
        Kind::Program => ("experiments", 2),
        Kind::Definition => ("definitions", 2),
        _ => ("notes", 2),
    }
}

// A proof's assumptions and conclusion can have tests of their own.
// Follow just those exact claim versions, not every two-hop neighbor.
fn neighborhood<'a>(db: &Index<'a>, focus: Row<'a>) -> HashMap<&'a str, usize> {
    let mut nearby = db.distances(focus, 1, "all");
    for claim in focus.claims() {
        for &(row, pin) in db.incoming(text(claim, "id")) {
            if row.data["tag"] == "counterexample"
                && !text(row.data, "scope").is_empty()
                && pin["version"] == claim["version"]
                && row.links().iter().find(|l| l["rel"] == "input") == Some(pin)
            {
                nearby.entry(row.id).or_insert(2);
            }
        }
    }
    nearby
}

pub(super) fn solutions<'a>(db: &'a Index<'_>) -> impl Iterator<Item = Row<'a>> {
    let root = db.root;
    array(root.data, "proofs")
        .iter()
        .filter_map(move |p| db.by_id.get(p.as_str()?).copied())
        .filter(move |p| {
            p.kind == Kind::Proof
                && p.checked()
                && p.data["certified"] == true
                && p.status() == root.status()
        })
}

pub(super) struct Selection<'a> {
    pub areas: Vec<(String, usize)>,
    pub changes: Vec<&'a Value>,
    groups: BTreeMap<(bool, u8, bool), Vec<Entry<'a>>>,
}

impl<'a> Selection<'a> {
    pub fn evidence(self) -> impl Iterator<Item = Entry<'a>> {
        self.groups.into_values().flatten()
    }
}

// Start with the newest entry from each category. Among otherwise equal
// records prefer an author not yet represented over a burst from one agent.
pub(super) fn records<'a>(
    q: &Query,
    db: &Index<'a>,
    focus: Row<'a>,
    events: &'a [Value],
) -> Selection<'a> {
    let nearby = q.id.as_ref().map(|_| neighborhood(db, focus));
    let visible =
        |r: Row<'_>| r.matches(q) && nearby.as_ref().is_none_or(|set| set.contains_key(r.id));
    let index_areas = nearby.is_none() && q.kind.is_none();
    let depth = q.area.as_ref().map_or(0, area::Filter::depth);
    let mut areas: Vec<(String, usize)> = Vec::new();
    let mut positions = HashMap::new();
    let mut first = HashSet::new();
    let mut authors = HashSet::new();
    let mut groups = BTreeMap::new();
    for &row in db.records.iter().rev() {
        if row.id == focus.id || row.id == db.root.id || !visible(row) {
            continue;
        }
        if index_areas && let Some(name) = area::branch(text(row.data, "area"), depth) {
            let position = positions.entry(name.to_lowercase()).or_insert_with(|| {
                areas.push((name, 0));
                areas.len() - 1
            });
            areas[*position].1 += 1;
        }
        let (name, priority) = group(row);
        let repeated = !first.insert(name);
        let repeated_author = !authors.insert(text(row.data, "agent"));
        groups
            .entry((repeated, priority, repeated && repeated_author))
            .or_insert_with(Vec::new)
            .push((name, row));
    }

    let mut changes = vec![];
    if q.since.is_some() || q.detail {
        let mut changed = HashSet::new();
        for event in events.iter().rev() {
            if event["seq"].as_i64().unwrap_or(0) <= q.since.unwrap_or(0) {
                break;
            }
            let id = text(event, "id");
            if db.by_id.get(id).is_some_and(|r| visible(*r)) && changed.insert(id) {
                changes.push(event);
            }
        }
    }
    Selection {
        areas,
        changes,
        groups,
    }
}
