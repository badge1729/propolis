//! Read-only projections. Only the runtime can assign verification status.
//! The desktop, graph and agent context share one view of a revision.
use crate::Kind;
use crate::model::{Link, State, ViewRecord};
use crate::protocol::{Op, Query};
use anyhow::{Result, bail, ensure};
use row::Row;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};

mod context;
mod row;
mod search;
pub(crate) use search::Search;
mod snapshot;
#[cfg(test)]
mod tests;

/// Read one additional event to distinguish a complete summary from a burst.
pub(crate) const CONTEXT_EVENTS: usize = 40;

// A long proof type is never shown as a fragment. Both context and search
// direct readers to the exact declaration, even if the proof body is short.
fn read_request(root: &Value, row: &Value) -> Value {
    let mut request = crate::reading::read_request(root, row);
    if row["kind"] == "proof" && row["signatureTruncated"] == true {
        request["detail"] = json!(true);
    }
    request
}

pub(crate) fn document_summary(q: &Query, item: &ViewRecord) -> Result<Value> {
    item.validate(q)?;
    let mut out = snapshot::summary(item);
    out["links"] = json!([]);
    Ok(out)
}

pub fn query(q: &Query, records: &[ViewRecord], events: &[crate::store::Event]) -> Result<Value> {
    query_in_scope(q, records, events, None)
}

/// Focused queries load a subgraph but still describe the whole investigation.
pub(crate) struct Scope {
    pub total: usize,
    pub has_proofs: bool,
}

pub(crate) fn query_in_scope(
    q: &Query,
    records: &[ViewRecord],
    events: &[crate::store::Event],
    scope: Option<Scope>,
) -> Result<Value> {
    let db = Index::new(q, records, scope)?;
    match q.op {
        Op::Graph => graph(q, &db),
        Op::Context => context::context(q, &db, events),
        Op::Snapshot => Ok(snapshot::snapshot(&db, events)),
        op => bail!("Unexpected view {op:?}"),
    }
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}
fn array<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map(Vec::as_slice).unwrap_or_default()
}
fn short(value: &str, size: usize) -> String {
    match value.char_indices().nth(size) {
        Some((end, _)) => format!("{}…", &value[..end]),
        None => value.to_owned(),
    }
}
fn paginate(q: &Query, reply: &mut Value, end: usize, total: usize) {
    reply["total"] = json!(total);
    if end < total {
        let next = q.next_page(end);
        reply["nextOffset"] = json!(end);
        reply["pageRequest"] = next;
    }
}

fn layer(rel: &str) -> &'static str {
    match rel {
        "proves" | "refutes" | "uses" | "requires" => "proof",
        "inspired_by" | "input" | "evidence" | "cites" => "provenance",
        _ => "research",
    }
}
// A fixed definition always names the historical revision. Only a matching
// live version can supply the current label, status and staleness.
enum Target<'a> {
    Frozen,
    Changed,
    Current(Row<'a>),
}
impl Target<'_> {
    fn stale(&self) -> bool {
        match self {
            Self::Changed => true,
            Self::Current(row) => row.facts.state == State::Stale,
            Self::Frozen => false,
        }
    }
}

struct Index<'a> {
    route: crate::protocol::Route,
    scope: Scope,
    root: Row<'a>,
    records: &'a [ViewRecord],
    by_id: HashMap<&'a str, Row<'a>>,
    incoming: HashMap<&'a str, Vec<(Row<'a>, &'a Link)>>,
}
impl<'a> Index<'a> {
    fn new(q: &Query, records: &'a [ViewRecord], counts: Option<Scope>) -> Result<Self> {
        let scope = q.root.as_deref().unwrap_or_default();
        let mut by_id = HashMap::with_capacity(records.len());
        let mut incoming: HashMap<_, Vec<_>> = HashMap::new();
        for row in records {
            row.validate(q)?;
            ensure!(
                by_id.insert(row.id(), row).is_none(),
                "Duplicate record ID in investigation"
            );
            for link in row.links() {
                incoming
                    .entry(link.id.as_str())
                    .or_default()
                    .push((row, link));
            }
        }
        let root = by_id
            .get(scope)
            .copied()
            .ok_or_else(|| anyhow::anyhow!("Unknown investigation. Use list and supply root."))?;
        Ok(Self {
            route: q.route,
            scope: counts.unwrap_or_else(|| Scope {
                total: records.len(),
                has_proofs: records
                    .iter()
                    .any(|r| r.kind() == Kind::Proof && r.matches(q)),
            }),
            root,
            records,
            by_id,
            incoming,
        })
    }
    fn focus(&self, q: &Query) -> Result<Row<'a>> {
        let id = q.id.as_deref().unwrap_or_default();
        if id.is_empty() {
            return Ok(self.root);
        }
        self.by_id
            .get(id)
            .copied()
            .ok_or_else(|| crate::Failure::missing(self.root.id(), id))
    }
    fn incoming(&self, id: &str) -> &[(Row<'a>, &'a Link)] {
        self.incoming.get(id).map(Vec::as_slice).unwrap_or_default()
    }
    fn target(&self, owner: Row<'_>, link: &Link) -> Target<'a> {
        if owner.record.frozen_input(link) {
            return Target::Frozen;
        }
        match self.by_id.get(link.id.as_str()) {
            Some(row) if row.record.version == link.version => Target::Current(row),
            _ => Target::Changed,
        }
    }
    fn pin(&self, owner: Row<'_>, link: &Link) -> Value {
        let mut pin = json!(owner.record.scoped(link));
        let target = self.target(owner, link);
        match target {
            Target::Frozen => pin["pinned"] = json!(true),
            Target::Changed => pin["changed"] = json!(true),
            Target::Current(_) => {}
        }
        if link.hard() && target.stale() {
            pin["stale"] = json!(true);
        }
        pin
    }

    // A pinned definition belongs to the objective's historical revision.
    // Editing the working definition does not invalidate that objective.
    fn consumers(&self, id: &str) -> impl DoubleEndedIterator<Item = (Row<'a>, &'a Link)> + '_ {
        self.incoming(id)
            .iter()
            .filter(|(owner, link)| link.hard() && !owner.record.frozen_input(link))
            .copied()
    }

    fn direct_count(&self, row: Row<'_>) -> usize {
        self.consumers(row.id())
            .map(|(r, _)| r.id())
            .collect::<HashSet<_>>()
            .len()
    }

    /// Breadth first, with one incoming witness per consumer. Both counts
    /// and pages use this order, even for diamonds and research cycles.
    fn downstream(&self, focus: Row<'a>) -> Vec<(Row<'a>, &'a Link)> {
        let mut seen = HashSet::from([focus.id()]);
        let mut rows = Vec::new();
        let mut pending = VecDeque::from([focus.id()]);
        while let Some(id) = pending.pop_front() {
            for (row, link) in self.consumers(id).rev() {
                if seen.insert(row.id()) {
                    pending.push_back(row.id());
                    rows.push((row, link));
                }
            }
        }
        rows
    }

    // Explore in both directions. Speculative research cycles are legal.
    fn distances(
        &self,
        focus: Row<'a>,
        depth: usize,
        layer_filter: &str,
    ) -> HashMap<&'a str, usize> {
        let mut distances = HashMap::from([(focus.id(), 0)]);
        let mut pending = VecDeque::from([(focus, 0)]);
        while let Some((row, d)) = pending.pop_front() {
            if d == depth {
                continue;
            }
            let outward = row
                .links()
                .iter()
                .filter_map(|l| self.by_id.get(l.id.as_str()).map(|other| (*other, l)));
            for (next, l) in outward.chain(self.incoming(row.id()).iter().copied()) {
                if layer_filter != "all" && layer_filter != layer(l.rel.as_str()) {
                    continue;
                }
                if let std::collections::hash_map::Entry::Vacant(slot) = distances.entry(next.id())
                {
                    slot.insert(d + 1);
                    pending.push_back((next, d + 1));
                }
            }
        }
        distances
    }
}

fn graph(q: &Query, db: &Index<'_>) -> Result<Value> {
    let filter = q.layer.as_deref().unwrap_or("all");
    let limit = q.limit.unwrap_or(50);
    let offset = q.offset.unwrap_or_default();
    let depth = q.depth.unwrap_or(2);
    let focus = db.focus(q)?;
    let distance = (!q.id.as_deref().unwrap_or_default().is_empty())
        .then(|| db.distances(focus, depth, filter));
    let mut records: Vec<_> = db
        .records
        .iter()
        .rev()
        .filter(|r| {
            if let Some(distances) = &distance {
                return distances.contains_key(r.id());
            }
            filter == "all"
                || r.id() == db.root.id()
                || (filter == "research" && !matches!(r.kind(), Kind::Proof | Kind::Definition))
                || (filter == "provenance" && r.kind() == Kind::Program)
                || r.links().iter().any(|l| layer(l.rel.as_str()) == filter)
                || db
                    .incoming(r.id())
                    .iter()
                    .any(|(_, l)| layer(l.rel.as_str()) == filter)
                || (filter == "proof"
                    && matches!(
                        r.kind(),
                        Kind::Statement | Kind::Proof | Kind::Definition | Kind::Argument
                    ))
        })
        .collect();
    if let Some(distances) = &distance {
        records.sort_by_key(|r| distances[r.id()]);
    } else {
        records.sort_by_key(|r| r.id() != db.root.id());
    }
    let guard = crate::reading::page_guard(
        records
            .iter()
            .map(|r| (r.id(), r.record.revision, r.facts.state.name()))
            .collect::<Vec<_>>(),
    );
    if let Some(reply) = q.restart_if_changed(&guard) {
        return Ok(reply);
    }
    let visible: HashSet<_> = records.iter().map(|r| r.id()).collect();
    let mut nodes = vec![];
    let mut edges = vec![];
    for row in records.iter().skip(offset).take(limit) {
        let mut node = row.card();
        if filter == "proof" {
            match row.kind() {
                Kind::Statement | Kind::Problem => node["operator"] = json!("or"),
                Kind::Proof | Kind::Argument => node["operator"] = json!("and"),
                _ => {}
            }
        }
        nodes.push(node);
        for link in row.links() {
            let name = layer(link.rel.as_str());
            if (filter == "all" || filter == name) && visible.contains(link.id.as_str()) {
                let mut edge = db.pin(row, link);
                edge["to"] = edge
                    .as_object_mut()
                    .unwrap()
                    .remove("id")
                    .unwrap_or_default();
                edge["from"] = json!(row.id());
                edge["layer"] = json!(name);
                edges.push(edge);
            }
        }
    }
    let mut reply = json!({"root":db.root.id(),"layer":filter,"nodes":nodes,"edges":edges});
    paginate(q, &mut reply, offset.saturating_add(limit), records.len());
    if let Some(next) = reply.get_mut("pageRequest") {
        next["pageGuard"] = json!(guard);
    }
    Ok(reply)
}
