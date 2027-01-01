//! Cards, search, and context borrow the same typed records and evidence.
use super::short;
use crate::{
    Kind,
    model::{Link, State, Verdict, ViewRecord},
    protocol::{Op, Query, reference},
    store::Outcome,
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

pub(super) type Row<'a> = &'a ViewRecord;

impl ViewRecord {
    pub(super) fn validate(&self, q: &Query) -> Result<()> {
        ensure!(!self.record.root.is_empty(), "Missing investigation ID");
        if q.op != Op::Library
            && let Some(scope) = q.root.as_deref()
        {
            ensure!(scope == self.record.root, "Record outside investigation");
        }
        ensure!(!self.id().is_empty(), "Missing record ID");
        Ok(())
    }

    pub(super) fn warning(&self) -> bool {
        self.facts
            .result
            .as_ref()
            .and_then(|r| r.diagnostics.get("warning"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
    }

    pub(super) fn needs_attention(&self) -> bool {
        let failed = |outcome| {
            matches!(
                outcome,
                Outcome::Repair
                    | Outcome::Failed
                    | Outcome::Cancelled
                    | Outcome::Superseded
                    | Outcome::Interrupted
            )
        };
        matches!(self.facts.state, State::Stale | State::Conflict)
            || matches!(self.facts.state, State::Completed(outcome) if failed(outcome))
            || self.facts.validation.is_some_and(failed)
            || self.warning()
    }

    pub(super) fn group(&self) -> &'static str {
        if self.needs_attention() {
            return "Needs attention";
        }
        match self.facts.state {
            State::Active(_) => "In progress",
            State::Open | State::Completed(Outcome::Open) => "Open",
            State::Completed(Outcome::Checked) => "Checked",
            s if s.resolved() => "Checked",
            _ if self.facts.previously_checked == Some(true) => "Earlier checks",
            State::Verdict(Verdict::Conditional) => "Conditional",
            _ => "Other",
        }
    }

    pub(super) fn checked(&self) -> bool {
        match self.kind() {
            Kind::Definition => self.facts.state == State::Completed(Outcome::Checked),
            Kind::Proof => self.facts.state.resolved(),
            _ => false,
        }
    }

    pub(super) fn reusable(&self) -> bool {
        !matches!(self.facts.state, State::Stale | State::Active(_))
            && match self.kind() {
                Kind::Proof | Kind::Definition => self.checked(),
                Kind::Program => self.facts.state == State::Completed(Outcome::Finished),
                _ => true,
            }
    }

    pub(super) fn matches(&self, q: &Query) -> bool {
        q.area
            .as_ref()
            .is_none_or(|filter| filter.contains(&self.record.area))
            && q.kind
                .as_deref()
                .is_none_or(|s| s.is_empty() || s == self.kind().as_str())
    }

    pub(super) fn links(&self) -> &[Link] {
        &self.record.links
    }

    pub(super) fn claims(&self) -> impl Iterator<Item = &Link> {
        self.links().iter().filter(|l| l.is_claim())
    }

    pub(super) fn job(&self) -> Option<Value> {
        let job = self.facts.job.as_ref()?;
        Some(json!({"id":job.id,"status":job.status}))
    }

    pub(super) fn name(&self) -> std::borrow::Cow<'_, str> {
        if self.kind() == Kind::Proof && self.record.name().is_empty() {
            self.record.lean_name().into()
        } else {
            self.record.name().into()
        }
    }

    pub(super) fn label(&self) -> &str {
        [
            self.record.title.as_str(),
            self.record.formal(),
            &self.record.content,
        ]
        .into_iter()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .and_then(|s| s.lines().next())
        .unwrap_or(self.id())
    }

    pub(super) fn pin(&self, root: &str) -> Value {
        reference(root, self.id(), Some(self.record.revision))
    }

    pub(super) fn read(&self, root: &str, review: bool) -> Value {
        let mut request =
            crate::reading::read_pin(root, self.id(), Some(self.record.revision), review);
        if self.facts.signature_truncated {
            request["detail"] = true.into();
        }
        request
    }

    pub(super) fn identity(&self) -> Value {
        json!({"id":self.id(),"revision":self.record.revision,"version":self.record.version,"kind":self.kind().as_str()})
    }

    pub(super) fn validation(&self, out: &mut Value) {
        if let Some(validation) = self.facts.validation {
            out["validation"] = validation.name().into();
        }
        if let Some(pinned) = self.facts.pinned {
            out["pinned"] = pinned.into();
        }
    }

    pub(super) fn card(&self) -> Value {
        let mut out = self.identity();
        out["title"] = short(self.label(), 100).into();
        out["status"] = self.facts.state.name().into();
        let f = &self.record;
        for (key, s) in [
            ("area", f.area.as_str()),
            ("agent", &f.agent),
            ("tag", &f.tag),
            ("scope", &f.scope),
            ("language", self.record.body.language()),
        ] {
            if !s.is_empty() {
                out[key] = short(s, 120).into();
            }
        }
        // An ellipsis is never part of the Lean name an agent should call.
        let name = self.name();
        if !name.is_empty() && name.len() <= 2048 {
            out["name"] = name.into_owned().into();
        }
        if self.facts.state == State::Stale {
            out["stale"] = true.into();
        }
        if self.facts.previously_checked == Some(true) {
            out["previouslyChecked"] = true.into();
        }
        self.validation(&mut out);
        if self.kind() == Kind::Program && self.facts.result.is_some() {
            out["evidence"] = "experimental".into();
        }
        out
    }
}
