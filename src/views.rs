//! Read-only projections. Only the runtime can assign verification status.
//! The desktop, graph and handoff must agree about the same snapshot.
use crate::reading::{archived, option, read_request};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

mod context;
mod search;
mod snapshot;
#[cfg(test)]
mod tests;

pub fn query(project: &Path, q: &Value, records: &[Value], events: &[Value]) -> Result<Value> {
    match text(q, "op") {
        "library" | "search" | "find" => search::find(project, q, records),
        op => {
            let db = Index::new(q, records)?;
            match op {
                "graph" => graph(q, &db),
                "context" => context::context(q, &db, events),
                "snapshot" => Ok(snapshot::snapshot(&db, events)),
                _ => bail!("Unknown view '{op}'"),
            }
        }
    }
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}
fn array<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map(Vec::as_slice).unwrap_or_default()
}
fn result(row: &Value) -> &Value {
    if row["result"].is_object() {
        &row["result"]
    } else {
        &row["legacy_result"]
    }
}
fn short(value: &str, size: usize) -> String {
    match value.char_indices().nth(size) {
        Some((end, _)) => format!("{}…", &value[..end]),
        None => value.to_owned(),
    }
}
fn label(row: &Value) -> &str {
    ["title", "formal", "content", "id"]
        .into_iter()
        .map(|key| text(row, key).trim())
        .find(|s| !s.is_empty())
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or_default()
}
fn stale(row: &Value) -> bool {
    row["stale"] == true || row["status"] == "stale"
}
fn card(row: &Value) -> Value {
    let mut out = json!({
        "id": row["id"], "revision":row["revision"], "kind":row["kind"],
        "title":short(label(row),100), "status":row["status"]
    });
    for key in ["area", "agent", "tag", "scope", "language", "name"] {
        let s = text(row, key);
        if !s.is_empty() {
            out[key] = json!(short(s, 120));
        }
    }
    if stale(row) {
        out["stale"] = json!(true);
    }
    if row["previouslyChecked"] == true {
        out["previouslyChecked"] = json!(true);
    }
    for key in ["validation", "pinned"] {
        if !row[key].is_null() {
            out[key] = row[key].clone();
        }
    }
    if row["kind"] == "review" {
        out["evidence"] = json!("opinion");
    } else if row["kind"] == "experiment" && result(row).is_object() {
        out["evidence"] = json!(if archived(row) {
            "archived experiment"
        } else {
            "experimental"
        });
    }
    crate::model::present_kind(&mut out);
    out
}
fn matches_filter(q: &Value, row: &Value) -> bool {
    let kind = text(row, "kind");
    let requested = text(q, "kind");
    (text(q, "area").is_empty() || q["area"] == row["area"])
        && (text(q, "role").is_empty() || q["role"] == kind)
        && (requested.is_empty() || requested == kind || requested == crate::model::primitive(kind))
}
fn paginate(q: &Value, reply: &mut Value, end: usize, total: usize) {
    reply["total"] = json!(total);
    if end < total {
        let mut next = q.clone();
        if next["root"] == "" {
            next.as_object_mut().unwrap().remove("root");
        }
        if next["op"] == "find" {
            next["op"] = json!("search");
        }
        next["offset"] = json!(end);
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
struct Index<'a> {
    root: &'a Value,
    records: &'a [Value],
    by_id: HashMap<&'a str, &'a Value>,
    // (dependent record, edge), for navigating from a premise to its consumers.
    incoming: HashMap<&'a str, Vec<(&'a Value, &'a Value)>>,
}
impl<'a> Index<'a> {
    fn new(q: &Value, records: &'a [Value]) -> Result<Self> {
        let mut by_id = HashMap::new();
        let mut incoming: HashMap<_, Vec<_>> = HashMap::new();
        for r in records {
            by_id.insert(text(r, "id"), r);
            for link in array(r, "links") {
                incoming
                    .entry(text(link, "id"))
                    .or_default()
                    .push((r, link));
            }
        }
        let root = by_id
            .get(text(q, "root"))
            .copied()
            .ok_or_else(|| anyhow::anyhow!("Unknown investigation. Use list and supply root."))?;
        Ok(Self {
            root,
            records,
            by_id,
            incoming,
        })
    }
    fn focus(&self, q: &Value) -> Result<&'a Value> {
        let id = text(q, "id");
        if id.is_empty() {
            return Ok(self.root);
        }
        self.by_id
            .get(id)
            .copied()
            .ok_or_else(|| anyhow::anyhow!("Unknown object {id} in this investigation"))
    }
    fn incoming(&self, id: &str) -> &[(&'a Value, &'a Value)] {
        self.incoming.get(id).map(Vec::as_slice).unwrap_or_default()
    }
    fn pin(&self, link: &Value) -> Value {
        // Project just the persisted link identity. A cached label, verdict or
        // stale flag for a previous head cannot describe this read.
        let mut pin = json!({"id":link["id"],"rel":link["rel"]});
        for key in ["revision", "version"] {
            if !link[key].is_null() {
                pin[key] = link[key].clone();
            }
        }
        // A fixed problem names an immutable historical input. Editing the
        // definition's head does not edit the original mathematical question.
        if link["pinned"] == true {
            pin["pinned"] = json!(true);
            return pin;
        }
        let target = self.by_id.get(text(link, "id"));
        let changed =
            target.is_none_or(|r| !link["version"].is_null() && r["version"] != link["version"]);
        if changed {
            pin["changed"] = json!(true);
        }
        if (layer(text(link, "rel")) == "proof" || link["rel"] == "input")
            && (changed || target.is_some_and(|r| stale(r)))
        {
            pin["stale"] = json!(true);
        }
        pin
    }

    // Explore in both directions. Speculative research cycles are legal.
    fn distances(
        &self,
        focus: &'a Value,
        depth: usize,
        layer_filter: &str,
    ) -> HashMap<&'a str, usize> {
        let mut distances = HashMap::from([(text(focus, "id"), 0)]);
        let mut pending = VecDeque::from([(focus, 0)]);
        while let Some((row, d)) = pending.pop_front() {
            if d == depth {
                continue;
            }
            let outward = array(row, "links")
                .iter()
                .filter_map(|l| self.by_id.get(text(l, "id")).map(|other| (*other, l)));
            for (next, l) in outward.chain(self.incoming(text(row, "id")).iter().copied()) {
                if layer_filter != "all" && layer_filter != layer(text(l, "rel")) {
                    continue;
                }
                if let std::collections::hash_map::Entry::Vacant(slot) =
                    distances.entry(text(next, "id"))
                {
                    slot.insert(d + 1);
                    pending.push_back((next, d + 1));
                }
            }
        }
        distances
    }
}

fn graph(q: &Value, db: &Index<'_>) -> Result<Value> {
    let filter = match text(q, "layer") {
        "" => "all",
        l @ ("all" | "proof" | "provenance" | "research") => l,
        _ => bail!("layer must be all, proof, provenance or research"),
    };
    let limit = option(q, "limit", 50, 1, crate::protocol::MAX_GRAPH_NODES)?;
    let offset = option(q, "offset", 0, 0, usize::MAX)?;
    let depth = option(q, "depth", 2, 1, 8)?;
    let focus = db.focus(q)?;
    let distance = (!text(q, "id").is_empty()).then(|| db.distances(focus, depth, filter));
    let mut records: Vec<_> = db
        .records
        .iter()
        .rev()
        .filter(|r| {
            if let Some(distances) = &distance {
                return distances.contains_key(text(r, "id"));
            }
            filter == "all"
                || r["id"] == db.root["id"]
                || (filter == "research" && !matches!(text(r, "kind"), "proof" | "definition"))
                || (filter == "provenance"
                    && matches!(text(r, "kind"), "experiment" | "reference" | "artifact"))
                || array(r, "links")
                    .iter()
                    .any(|l| layer(text(l, "rel")) == filter)
                || db
                    .incoming(text(r, "id"))
                    .iter()
                    .any(|(_, l)| layer(text(l, "rel")) == filter)
                || (filter == "proof"
                    && matches!(
                        text(r, "kind"),
                        "statement" | "proof" | "definition" | "argument"
                    ))
        })
        .collect();
    if let Some(distances) = &distance {
        records.sort_by_key(|r| distances[text(r, "id")]);
    } else {
        records.sort_by_key(|r| r["id"] != db.root["id"]);
    }
    let visible: HashSet<_> = records.iter().map(|r| text(r, "id")).collect();
    let mut nodes = vec![];
    let mut edges = vec![];
    for row in records.iter().skip(offset).take(limit) {
        let mut node = card(row);
        node["version"] = row["version"].clone();
        if filter == "proof" {
            match text(row, "kind") {
                "statement" | "problem" => node["operator"] = json!("or"),
                "proof" | "argument" => node["operator"] = json!("and"),
                _ => {}
            }
        }
        nodes.push(node);
        for link in array(row, "links") {
            let name = layer(text(link, "rel"));
            if (filter == "all" || filter == name) && visible.contains(text(link, "id")) {
                let mut edge = db.pin(link);
                edge["to"] = edge
                    .as_object_mut()
                    .unwrap()
                    .remove("id")
                    .unwrap_or_default();
                edge["from"] = row["id"].clone();
                edge["layer"] = json!(name);
                edges.push(edge);
            }
        }
    }
    let mut reply = json!({"root":db.root["id"],"layer":filter,"nodes":nodes,"edges":edges});
    paginate(q, &mut reply, offset.saturating_add(limit), records.len());
    Ok(reply)
}
