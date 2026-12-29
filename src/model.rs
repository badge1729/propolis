//! Stored records and dependency tracking. A version advances only when
//! downstream consumers must review their inputs again.
mod edit;
mod projection;
mod validation;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// Stored roles keep old databases and the original desktop compatible.
pub const PRIMITIVES: &[&str] = &["document", "statement", "proof", "program", "artifact"];
pub fn primitive(role: &str) -> &str {
    match role {
        "problem" | "statement" => "statement",
        "definition" | "note" | "argument" | "approach" | "observation" | "construction"
        | "reference" | "review" | "handoff" => "document",
        "experiment" => "program",
        other => other,
    }
}
pub fn present_kind(row: &mut Value) {
    let Some(role) = row["kind"].as_str() else {
        return;
    };
    let kind = primitive(role);
    if role == kind {
        return;
    }
    let label = (!matches!(role, "note" | "experiment")).then(|| json!(role));
    row["kind"] = json!(kind);
    if let Some(label) = label {
        row["role"] = label;
    }
}

pub const KINDS: &[&str] = &[
    "problem",
    "statement",
    "definition",
    "proof",
    "argument",
    "experiment",
    "approach",
    "observation",
    "construction",
    "reference",
    "review",
    "handoff",
    "note",
    "artifact",
];
pub const RELS: &[&str] = &[
    "proves",
    "refutes",
    "uses",
    "requires",
    "input",
    "inspired_by",
    "related",
    "supports",
    "contradicts",
    "addresses",
    "reviews",
    "evidence",
    "cites",
    "blocks",
    "extends",
];
/// A reference to an exact revision and its material version.
#[derive(Default, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Link {
    pub id: String,
    pub rel: String,
    pub revision: i64,
    pub version: i64,
}
impl Link {
    pub(crate) fn is_conclusion(&self) -> bool {
        matches!(self.rel.as_str(), "proves" | "refutes")
    }
    pub(crate) fn is_claim(&self) -> bool {
        self.is_conclusion() || self.rel == "requires"
    }
    pub fn hard(&self) -> bool {
        self.is_claim() || matches!(self.rel.as_str(), "uses" | "input")
    }
}
#[derive(Default, Clone, Debug, Serialize, Deserialize)]
/// A stored revision. The public request interface translates stored roles
/// into the five agent-facing kinds.
#[serde(default)]
pub struct Record {
    pub id: String,
    pub root: String,
    pub revision: i64,
    pub version: i64,
    pub kind: String,
    pub title: String,
    pub content: String,
    pub area: String,
    pub agent: String,
    pub updated: String,
    pub language: String,
    pub modules: Vec<String>,
    pub formal: String,
    pub scope: String,
    pub tag: String,
    pub links: Vec<Link>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legacy_result: Option<Value>,
    pub name: String,
}
impl Record {
    pub fn target(&self) -> Option<&Link> {
        self.links.iter().find(|link| link.is_conclusion())
    }
    pub fn refs<'a>(&'a self, rel: &'a str) -> impl Iterator<Item = &'a Link> {
        self.links.iter().filter(move |l| l.rel == rel)
    }
    pub fn is_goal(&self) -> bool {
        matches!(self.kind.as_str(), "problem" | "statement")
    }
    pub(crate) fn is_lean(&self) -> bool {
        self.is_goal() || matches!(self.kind.as_str(), "proof" | "definition")
    }

    pub(crate) fn next_revision(&self) -> Result<i64> {
        self.revision
            .checked_add(1)
            .context("Revision limit reached")
    }

    pub(crate) fn frozen_input(&self, l: &Link) -> bool {
        self.kind == "problem" && !self.formal.trim().is_empty() && l.rel == "uses"
    }
    /// Only these edges follow mutable heads. Formal objectives read the
    /// exact definition snapshots stored with the original proposition.
    pub(crate) fn live_inputs(&self) -> impl Iterator<Item = &Link> {
        self.links
            .iter()
            .filter(|l| l.hard() && !self.frozen_input(l))
    }
    pub fn unchecked(&self) -> Result<Value> {
        let mut row = serde_json::to_value(self)?;
        row["stale"] = json!(false);
        row["status"] = json!(match self.kind.as_str() {
            "statement" | "problem" => "open",
            "proof" | "definition" => "unchecked",
            _ => "saved",
        });
        if self.kind == "proof" {
            row["name"] = json!(self.lean_name())
        }
        if self.kind == "problem" {
            for (idx, l) in self.links.iter().enumerate() {
                if self.frozen_input(l) {
                    row["links"][idx]["pinned"] = json!(true);
                }
            }
        }
        Ok(row)
    }
    // Programs receive the exact input revision in their JSON payload. A
    // deliberate re-pin can change this even if the parent only changed title.
    fn material_links(&self) -> impl Iterator<Item = (&str, &str, i64, Option<i64>)> {
        self.links.iter().filter(|link| link.hard()).map(|link| {
            let revision =
                (self.kind == "experiment" && link.rel == "input").then_some(link.revision);
            (link.rel.as_str(), link.id.as_str(), link.version, revision)
        })
    }

    pub fn same_inputs(&self, old: &Record) -> bool {
        primitive(&self.kind) == primitive(&old.kind)
            && (self.kind == "definition") == (old.kind == "definition")
            && self.formal == old.formal
            && self.modules == old.modules
            && self.name == old.name
            // Lean declarations and proofs may spell their language explicitly
            // or leave it implicit. Only programs can change interpreters.
            && (self.kind != "experiment" || self.language == old.language)
            && (self.scope == old.scope || self.is_lean())
            && (self.content == old.content || (self.is_goal() && !self.formal.is_empty()))
            && self.material_links().eq(old.material_links())
    }
    pub fn lean_name(&self) -> String {
        if self.name.is_empty() {
            format!("Propolis_{}", self.id.replace('@', "p").replace('-', ""))
        } else {
            self.name.clone()
        }
    }
}
pub(crate) struct Graph {
    pub records: Vec<Record>,
    ids: HashMap<String, usize>,
    pub stale: HashSet<String>,
}
impl Graph {
    pub fn new(records: Vec<Record>) -> Self {
        let ids: HashMap<_, _> = records
            .iter()
            .enumerate()
            .map(|(i, r)| (r.id.clone(), i))
            .collect();
        let mut users: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut pending = Vec::new();
        for r in &records {
            for link in r.live_inputs() {
                users.entry(&link.id).or_default().push(&r.id);
                if ids
                    .get(&link.id)
                    .is_none_or(|&i| records[i].version != link.version)
                {
                    pending.push(r.id.as_str())
                }
            }
        }
        let mut stale = HashSet::new();
        while let Some(id) = pending.pop() {
            if stale.insert(id.to_owned())
                && let Some(next) = users.get(id)
            {
                pending.extend(next)
            }
        }
        Self {
            records,
            ids,
            stale,
        }
    }
    pub fn get(&self, id: &str) -> Result<&Record> {
        self.ids
            .get(id)
            .map(|&i| &self.records[i])
            .with_context(|| format!("Unknown record {id} in this investigation"))
    }
    pub fn current(&self, id: &str) -> Result<&Record> {
        ensure!(
            !self.stale.contains(id),
            "{id} has changed inputs. Inspect and update its links explicitly."
        );
        self.get(id)
    }
    pub(crate) fn current_input(&self, link: &Link) -> Result<&Record> {
        let dep = self.current(&link.id)?;
        ensure!(
            dep.version == link.version,
            "Changed input {}. Review and resubmit links.",
            link.id
        );
        Ok(dep)
    }

    /// Editorial revisions leave every material edge and version intact.
    pub fn replacing(mut self, subject: &Record) -> Result<(Self, Vec<String>)> {
        let &index = self
            .ids
            .get(&subject.id)
            .context("Missing original revision")?;
        let same_version = self.records[index].version == subject.version;
        self.records[index] = subject.clone();
        if same_version {
            return Ok((self, Vec::new()));
        }
        let updated = Self::new(self.records);
        let mut invalidated: Vec<_> = updated.stale.difference(&self.stale).cloned().collect();
        invalidated.sort();
        Ok((updated, invalidated))
    }
}

pub fn require_revision(q: &Value, r: &Record) -> Result<()> {
    ensure!(
        q["revision"].as_i64() == Some(r.revision),
        "Provide current revision {} for {}. Read it again before retrying.",
        r.revision,
        r.id
    );
    Ok(())
}
