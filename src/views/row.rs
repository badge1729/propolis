//! A borrowed, classified head. Large bodies and receipts stay in the
//! original snapshot. Every surface gets the same identity and evidence rules.
use super::{array, short, text};
use crate::{
    Kind,
    model::archived,
    protocol::{Op, Query},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Stale,
    Active,
    Current,
}

#[derive(Clone, Copy)]
pub(super) struct Row<'a> {
    pub data: &'a Value,
    pub id: &'a str,
    pub kind: Kind,
    pub state: State,
}

impl<'a> Row<'a> {
    pub fn new(q: &Query, data: &'a Value) -> Result<Self> {
        if q.op != Op::Library
            && let (Some(scope), Some(actual)) = (q.root.as_deref(), data["root"].as_str())
        {
            ensure!(scope == actual, "Record outside investigation");
        }
        let id = data["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("Missing record ID")?;
        let kind = Kind::parse(text(data, "kind"))?;
        let state = match text(data, "status") {
            "stale" => State::Stale,
            _ if data["stale"] == true => State::Stale,
            "pending" | "queued" | "running" | "starting" | "checking" => State::Active,
            _ => State::Current,
        };
        Ok(Self {
            data,
            id,
            kind,
            state,
        })
    }
    pub fn status(self) -> &'a str {
        text(self.data, "status")
    }
    pub fn checked(self) -> bool {
        self.state == State::Current
            && matches!(
                (self.kind, self.status()),
                (Kind::Definition, "checked") | (Kind::Proof, "replayed" | "refuted")
            )
    }
    pub fn reusable(self) -> bool {
        self.state == State::Current
            && !archived(self.data)
            && match self.kind {
                Kind::Proof | Kind::Definition => self.checked(),
                Kind::Program => self.status() == "finished",
                _ => true,
            }
    }
    pub fn matches(self, q: &Query) -> bool {
        q.area
            .as_ref()
            .is_none_or(|filter| filter.contains(text(self.data, "area")))
            && q.kind.as_deref().is_none_or(|s| {
                s.is_empty() || s == text(self.data, "kind") || s == self.kind.as_str()
            })
    }
    pub fn links(self) -> &'a [Value] {
        array(self.data, "links")
    }
    pub fn claims(self) -> impl Iterator<Item = &'a Value> {
        self.links()
            .iter()
            .filter(|l| matches!(text(l, "rel"), "proves" | "refutes" | "requires"))
    }
    pub fn job(self) -> Option<Value> {
        let job = self.data.get("job")?.as_object()?;
        Some(json!({"id":job.get("id")?,"status":job.get("status")?}))
    }
    pub fn output(self) -> &'a Value {
        self.data
            .get("result")
            .filter(|r| r.is_object())
            .unwrap_or(&self.data["legacy_result"])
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
        json!({"id":self.id,"revision":self.data["revision"], "version":self.data["version"], "kind":self.kind.as_str()})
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
        if row["previouslyChecked"] == true {
            out["previouslyChecked"] = json!(true);
        }
        for key in ["validation", "pinned"] {
            if !row[key].is_null() {
                out[key] = row[key].clone();
            }
        }
        if self.kind == Kind::Program && self.output().is_object() {
            out["evidence"] = json!(if archived(row) {
                "archived experiment"
            } else {
                "experimental"
            });
        }
        out
    }
}
