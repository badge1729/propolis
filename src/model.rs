//! Stored records and dependency tracking. A version advances only when
//! downstream consumers must review their inputs again.
pub(crate) mod area;
mod body;
pub use body::{Body, Statement};
mod edit;
pub(crate) use edit::{Draft, Pin};
mod projection;
pub(crate) use projection::{Detail, Facts, Live, State, ViewRecord};
mod refresh;
mod validation;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
pub(crate) use validation::{History, check_witness_depth};

/// Record kinds exposed to agents and the desktop.
pub const PRIMITIVES: &[&str] = &["document", "statement", "definition", "proof", "program"];
pub const RELS: &[&str] = &["proves", "refutes", "requires", "uses", "input", "related"];

/// Typed storage identity. The root is a statement and a prose argument is a document.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Problem,
    Statement,
    Definition,
    Proof,
    Argument,
    #[serde(rename = "experiment", alias = "program")]
    Program,
    #[default]
    #[serde(
        rename = "note",
        alias = "document",
        alias = "approach",
        alias = "observation",
        alias = "construction",
        alias = "reference",
        alias = "review",
        alias = "handoff",
        alias = "artifact"
    )]
    Document,
}

impl Kind {
    pub fn storage_name(self) -> &'static str {
        match self {
            Self::Problem => "problem",
            Self::Statement => "statement",
            Self::Document => "note",
            Self::Definition => "definition",
            Self::Proof => "proof",
            Self::Argument => "argument",
            Self::Program => "experiment",
        }
    }
    /// Name exposed to agents. Serde retains the original storage names.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Problem | Self::Statement => "statement",
            Self::Definition => "definition",
            Self::Proof => "proof",
            Self::Program => "program",
            Self::Argument | Self::Document => "document",
        }
    }

    pub(crate) fn parse(raw: &str) -> Result<Self> {
        Self::deserialize(serde::de::value::StrDeserializer::<serde::de::value::Error>::new(raw))
            .map_err(|_| {
                anyhow::anyhow!("Expected a document, statement, definition, proof or program")
            })
    }
}

#[cfg(test)]
impl From<&str> for Kind {
    fn from(value: &str) -> Self {
        Self::parse(value).unwrap()
    }
}

pub fn primitive(raw: &str) -> &str {
    Kind::parse(raw).map(Kind::as_str).unwrap_or(raw)
}

pub fn present_kind(row: &mut Value) {
    if let Some(fields) = row.as_object_mut() {
        fields.remove("generated_title");
    }
    if let Some(kind) = row["kind"].as_str() {
        row["kind"] = json!(primitive(kind));
    }
}

pub(crate) fn is_material(rel: &str) -> bool {
    matches!(rel, "proves" | "refutes" | "requires" | "uses" | "input")
}
/// A reference to an exact revision and its material version.
#[derive(Default, Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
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
        is_material(&self.rel)
    }
}
#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize, Hash)]
/// A stored revision with its exact input pins.
#[serde(default)]
pub struct Record {
    pub id: String,
    pub root: String,
    pub revision: i64,
    pub version: i64,
    #[serde(flatten)]
    pub body: Body,
    pub title: String,
    /// Older revisions did not distinguish generated and authored titles.
    /// Preserve those labels until the author explicitly changes them.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub generated_title: bool,
    pub content: String,
    pub area: String,
    pub agent: String,
    pub updated: String,
    pub scope: String,
    pub tag: String,
    pub links: Vec<Link>,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Verdict {
    Replayed,
    Refuted,
    Conditional,
}

impl Verdict {
    fn name(self) -> &'static str {
        match self {
            Self::Replayed => "replayed",
            Self::Refuted => "refuted",
            Self::Conditional => "conditional",
        }
    }
}

#[derive(Serialize)]
pub(crate) struct ScopedLink<'a> {
    root: &'a str,
    #[serde(flatten)]
    link: &'a Link,
}

impl Record {
    pub(crate) fn objective_version(&self, pin: bool) -> Option<i64> {
        if self.kind() == Kind::Problem && pin {
            Some(self.version)
        } else {
            self.objective_target().map(|link| link.version)
        }
    }
    pub(crate) fn objective_target(&self) -> Option<&Link> {
        self.target().filter(|link| {
            self.kind() == Kind::Proof && link.id == self.root && !self.has_premises()
        })
    }
    pub(crate) fn has_premises(&self) -> bool {
        self.refs("requires").next().is_some()
    }
    pub fn target(&self) -> Option<&Link> {
        self.links.iter().find(|link| link.is_conclusion())
    }
    pub fn refs<'a>(&'a self, rel: &'a str) -> impl Iterator<Item = &'a Link> {
        self.links.iter().filter(move |l| l.rel == rel)
    }
    pub fn is_goal(&self) -> bool {
        matches!(self.kind(), Kind::Problem | Kind::Statement)
    }
    pub(crate) fn title_is_claim(&self) -> bool {
        self.formal().trim().is_empty() && self.content.trim().is_empty()
    }
    pub(crate) fn effective_content(&self) -> &str {
        if self.title_is_claim() {
            &self.title
        } else {
            &self.content
        }
    }
    pub(crate) fn is_lean(&self) -> bool {
        self.is_goal() || matches!(self.kind(), Kind::Proof | Kind::Definition)
    }

    pub(crate) fn next_revision(&self) -> Result<i64> {
        self.revision
            .checked_add(1)
            .context("Revision limit reached")
    }

    pub(crate) fn frozen_input(&self, l: &Link) -> bool {
        self.kind() == Kind::Problem && !self.formal().trim().is_empty() && l.rel == "uses"
    }
    /// Only these edges follow mutable heads. Formal objectives read the
    /// exact definition snapshots stored with the original proposition.
    pub(crate) fn live_inputs(&self) -> impl Iterator<Item = &Link> {
        self.links
            .iter()
            .filter(|l| l.hard() && !self.frozen_input(l))
    }
    // Negative roles are navigational only. Keep them out of the mathematical closure.
    pub(crate) fn indexed_links(&self) -> impl Iterator<Item = (&Link, i64)> {
        self.links.iter().map(|link| {
            let role = if !link.hard() || self.frozen_input(link) {
                -1
            } else {
                i64::from(self.kind() == Kind::Proof && link.is_conclusion())
            };
            (link, role)
        })
    }
    pub(crate) fn scoped<'a>(&'a self, link: &'a Link) -> ScopedLink<'a> {
        ScopedLink {
            root: &self.root,
            link,
        }
    }

    pub(crate) fn references(&self) -> Vec<ScopedLink<'_>> {
        self.links.iter().map(|link| self.scoped(link)).collect()
    }

    pub(crate) fn wire(&self, facts: Option<&Facts>) -> Result<Value> {
        #[derive(Serialize)]
        struct Wire<'a> {
            #[serde(flatten)]
            record: &'a Record,
            #[serde(flatten)]
            facts: Option<&'a Facts>,
        }
        let mut row = serde_json::to_value(Wire {
            record: self,
            facts,
        })?;
        let fields = row.as_object_mut().context("Expected record")?;
        fields.remove("generated_title");
        let links = fields
            .get_mut("links")
            .and_then(Value::as_array_mut)
            .context("Expected links")?;
        for (link, pin) in links.iter_mut().zip(&self.links) {
            link["root"] = json!(self.root);
            if self.frozen_input(pin) {
                link["pinned"] = true.into();
            }
        }
        if self.kind() == Kind::Proof && self.name().is_empty() {
            row["name"] = self.lean_name().into();
        }
        Ok(row)
    }

    pub fn unchecked(&self) -> Result<Value> {
        Facts::new(self.kind()).render(self)
    }
    // Programs receive the exact input revision in their JSON payload. A
    // deliberate re-pin can change this even if the parent only changed title.
    fn material_links(&self) -> impl Iterator<Item = (&str, &str, i64, Option<i64>)> {
        self.links.iter().filter(|link| link.hard()).map(|link| {
            let revision =
                (self.kind() == Kind::Program && link.rel == "input").then_some(link.revision);
            (link.rel.as_str(), link.id.as_str(), link.version, revision)
        })
    }

    pub fn same_inputs(&self, old: &Record) -> bool {
        self.kind().as_str() == old.kind().as_str()
            && self.witness() == old.witness()
            && self.formal() == old.formal()
            && self.modules() == old.modules()
            && self.name() == old.name()
            // Lean declarations and proofs may spell their language explicitly
            // or leave it implicit. Only programs can change interpreters.
            && (self.kind() != Kind::Program || self.language() == old.language())
            && (self.scope == old.scope || !self.formal().trim().is_empty())
            && (self.content == old.content || (self.is_goal() && !self.formal().trim().is_empty()))
            // A title can be the complete mathematical statement.
            && (!self.title_is_claim() || self.title == old.title)
            && self.material_links().eq(old.material_links())
    }
    pub fn lean_name(&self) -> String {
        if self.name().is_empty() {
            format!("Propolis_{}", self.id.replace('@', "p").replace('-', ""))
        } else {
            self.name().to_owned()
        }
    }
}
#[derive(Default)]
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
        let mut graph = Self {
            records,
            ids,
            stale: HashSet::new(),
        };
        graph.stale = graph.stale_ids();
        graph
    }

    fn stale_ids(&self) -> HashSet<String> {
        let mut pending = Vec::new();
        for (i, r) in self.records.iter().enumerate() {
            if r.live_inputs().any(|l| {
                self.ids
                    .get(&l.id)
                    .is_none_or(|&j| self.records[j].version != l.version)
            }) {
                pending.push(i);
            }
        }
        // Most reads see only current inputs. Build reverse edges only if
        // something actually needs to propagate through this selection.
        let mut stale = HashSet::new();
        if pending.is_empty() {
            return stale;
        }
        let mut users = vec![Vec::new(); self.records.len()];
        for (i, r) in self.records.iter().enumerate() {
            for link in r.live_inputs() {
                if let Some(&j) = self.ids.get(&link.id) {
                    users[j].push(i);
                }
            }
        }
        while let Some(i) = pending.pop() {
            let id = &self.records[i].id;
            if !stale.contains(id) {
                stale.insert(id.clone());
                pending.extend_from_slice(&users[i]);
            }
        }
        stale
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
        let stale = self.stale_ids();
        let mut invalidated: Vec<_> = stale.difference(&self.stale).cloned().collect();
        self.stale = stale;
        invalidated.sort();
        Ok((self, invalidated))
    }
}

pub fn require_revision(revision: i64, r: &Record) -> Result<()> {
    ensure!(
        revision == r.revision,
        "Provide current revision {} for {}. Read it again before retrying.",
        r.revision,
        r.id
    );
    Ok(())
}
