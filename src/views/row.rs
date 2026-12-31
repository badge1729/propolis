//! A borrowed, classified head. Large bodies and receipts stay in the
//! original snapshot. Every surface gets the same identity and evidence rules.
use super::{short, text};
use crate::{
    Kind,
    model::{Facts, ViewPin},
    protocol::{Op, Query},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

use crate::model::{State, ViewRecord};

#[derive(Clone, Copy)]
pub(super) struct Row<'a> {
    pub facts: &'a Facts,
    pub data: &'a Value,
    pub id: &'a str,
    pub kind: Kind,
    pub state: State,
}

impl<'a> Row<'a> {
    pub fn new(q: &Query, item: &'a ViewRecord, data: &'a Value) -> Result<Self> {
        let facts = &item.facts;
        if q.op != Op::Library
            && let Some(scope) = q.root.as_deref()
        {
            ensure!(
                facts.root.is_empty() || scope == facts.root,
                "Record outside investigation"
            );
        }
        ensure!(!facts.id.is_empty(), "Missing record ID");
        Ok(Self {
            data,
            id: &facts.id,
            facts,
            kind: item.kind,
            state: item.state,
        })
    }
    pub fn needs_attention(self) -> bool {
        matches!(self.state, State::Stale | State::NeedsAttention)
            || self.facts.validation_failed
            || self.facts.warning
    }
    pub fn group(self) -> &'static str {
        if self.needs_attention() {
            return "Needs attention";
        }
        if self.state == State::Active {
            return "In progress";
        }
        match self.state {
            State::Open => "Open",
            State::Replayed | State::Checked | State::Refuted => "Checked",
            _ if self.facts.previously_checked == Some(true) => "Earlier checks",
            State::Conditional => "Conditional",
            _ => "Other",
        }
    }
    pub fn checked(self) -> bool {
        match self.kind {
            Kind::Definition => self.state == State::Checked,
            Kind::Proof => self.state.resolved(),
            _ => false,
        }
    }
    pub fn reusable(self) -> bool {
        !matches!(self.state, State::Stale | State::Active)
            && match self.kind {
                Kind::Proof | Kind::Definition => self.checked(),
                Kind::Program => self.state == State::Finished,
                _ => true,
            }
    }
    pub fn matches(self, q: &Query) -> bool {
        q.area
            .as_ref()
            .is_none_or(|filter| filter.contains(&self.facts.area))
            && q.kind
                .as_deref()
                .is_none_or(|s| s.is_empty() || s == self.kind.as_str())
    }
    pub fn links(self) -> &'a [ViewPin] {
        &self.facts.links
    }
    pub fn claims(self) -> impl Iterator<Item = &'a ViewPin> {
        self.links()
            .iter()
            .filter(|l| matches!(l.rel.as_str(), "proves" | "refutes" | "requires"))
    }
    pub fn job(self) -> Option<Value> {
        let job = self.facts.job.as_ref()?;
        Some(json!({"id":job.id,"status":job.status}))
    }
    pub fn output(self) -> &'a Value {
        &self.data["result"]
    }
    pub fn label(self) -> &'a str {
        ["title", "formal", "content"]
            .into_iter()
            .map(|key| text(self.data, key).trim())
            .find(|s| !s.is_empty())
            .and_then(|s| s.lines().next())
            .unwrap_or(self.id)
    }
    pub fn identity(self) -> Value {
        json!({"id":self.id,"revision":self.facts.revision, "version":self.facts.version, "kind":self.kind.as_str()})
    }
    pub fn card(self) -> Value {
        let row = self.data;
        let mut out = self.identity();
        out["title"] = json!(short(self.label(), 100));
        out["status"] = row["status"].clone();
        for key in ["area", "agent", "tag", "scope", "language"] {
            let s = text(row, key);
            if !s.is_empty() {
                out[key] = json!(short(s, 120));
            }
        }
        // Lean names are executable identifiers. Never offer an ellipsis as
        // part of the name an agent should call.
        let name = text(row, "name");
        if !name.is_empty() && name.len() <= 2048 {
            out["name"] = row["name"].clone();
        }
        if self.state == State::Stale {
            out["stale"] = json!(true);
        }
        if self.facts.previously_checked == Some(true) {
            out["previouslyChecked"] = json!(true);
        }
        for key in ["validation", "pinned"] {
            if !row[key].is_null() {
                out[key] = row[key].clone();
            }
        }
        if self.kind == Kind::Program && self.output().is_object() {
            out["evidence"] = json!("experimental");
        }
        out
    }
}
