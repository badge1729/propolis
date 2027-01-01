//! Decide which records belong in a context before allocating space to them.
use super::{Index, Kind, Query, Row, State};

use crate::model::area;
use std::collections::{BTreeMap, HashMap, HashSet};

type Entry<'a> = (&'static str, Row<'a>);

fn group(row: Row<'_>) -> (&'static str, u8) {
    if row.needs_attention() {
        return ("needsAttention", 0);
    }
    if matches!(row.facts.state, State::Active(_)) {
        return ("active", 1);
    }
    match row.kind() {
        Kind::Statement if row.facts.state.resolved() => ("resolvedStatements", 1),
        Kind::Statement => ("openStatements", 0),
        Kind::Proof | Kind::Argument => ("alternatives", 1),
        _ if row.record.tag == "counterexample" => ("negativeFindings", 0),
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
        for &(row, pin) in db.incoming(claim.id.as_str()) {
            if (row.record.witness().is_some() || row.record.tag == "counterexample")
                && !row.record.scope.is_empty()
                && pin.version == claim.version
                && row.links().iter().find(|l| l.rel == "input") == Some(pin)
            {
                nearby.entry(row.id()).or_insert(2);
            }
        }
    }
    nearby
}

pub(super) fn solutions<'a>(db: &'a Index<'_>) -> impl Iterator<Item = Row<'a>> {
    let root = db.root;
    root.facts
        .proofs
        .iter()
        .filter_map(move |p| db.by_id.get(p.as_str()).copied())
        .filter(move |p| {
            p.kind() == Kind::Proof
                && p.checked()
                && p.facts.certified == Some(true)
                && p.facts.state == root.facts.state
        })
}

pub(super) struct Selection<'a> {
    pub areas: Vec<(String, usize)>,
    pub changes: Vec<&'a crate::store::Event>,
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
    events: &'a [crate::store::Event],
) -> Selection<'a> {
    let nearby = q.id.as_ref().map(|_| neighborhood(db, focus));
    let visible =
        |r: Row<'_>| r.matches(q) && nearby.as_ref().is_none_or(|set| set.contains_key(r.id()));
    let index_areas = nearby.is_none() && q.kind.is_none();
    let depth = q.area.as_ref().map_or(0, area::Filter::depth);
    let mut areas: Vec<(String, usize)> = Vec::new();
    let mut positions = HashMap::new();
    let mut first = HashSet::new();
    let mut authors = HashSet::new();
    let mut groups = BTreeMap::new();
    for row in db.records.iter().rev() {
        if row.id() == focus.id() || row.id() == db.root.id() || !visible(row) {
            continue;
        }
        if index_areas && let Some(name) = area::branch(row.record.area.as_str(), depth) {
            let position = positions.entry(name.to_lowercase()).or_insert_with(|| {
                areas.push((name, 0));
                areas.len() - 1
            });
            areas[*position].1 += 1;
        }
        let (name, priority) = group(row);
        let repeated = !first.insert(name);
        let repeated_author = !authors.insert(row.record.agent.as_str());
        groups
            .entry((repeated, priority, repeated && repeated_author))
            .or_insert_with(Vec::new)
            .push((name, row));
    }

    let mut changes = vec![];
    if q.since.is_some() || q.detail {
        let mut changed = HashSet::new();
        for event in events.iter().rev() {
            if event.seq.unwrap_or(0) <= q.since.unwrap_or(0) {
                break;
            }
            let id = event.id.as_str();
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
