//! Domain constraints applied before each revision is appended.
use super::{Graph, KINDS, Record};
use crate::lean::identifier;
use anyhow::{Context, Result, ensure};
use std::collections::HashSet;

impl Record {
    fn validate_fields(&self) -> Result<()> {
        ensure!(
            KINDS.contains(&self.kind.as_str()),
            "Invalid kind '{}'. See guide.",
            self.kind
        );
        ensure!(
            !self.title.trim().is_empty() && self.title.len() <= 1024,
            "Provide a title up to 1024 bytes"
        );
        if self.kind == "experiment" {
            ensure!(
                matches!(
                    self.language.as_str(),
                    "python" | "javascript" | "shell" | "rust"
                ),
                "Set experiment language to python, javascript, shell or rust"
            )
        } else {
            ensure!(
                self.language.is_empty()
                    || self.language == "lean"
                        && matches!(self.kind.as_str(), "proof" | "definition"),
                "language belongs to experiments"
            )
        }
        if !self.is_goal() {
            ensure!(
                self.formal.is_empty() && self.modules.is_empty(),
                "Set the formal proposition and modules on a problem or statement"
            )
        }
        if !self.name.is_empty() {
            ensure!(
                self.kind == "proof" && identifier(&self.name),
                "Only a proof may have a Lean declaration name"
            )
        }
        ensure!(
            self.modules.iter().all(|m| identifier(m)),
            "Invalid Lean module name"
        );
        Ok(())
    }
}

impl Graph {
    pub(super) fn validate(&self, r: &Record) -> Result<()> {
        r.validate_fields()?;
        let mut todo = Vec::new();
        for l in &r.links {
            let dep = self.get(&l.id)?;
            // The edit path already checked the immutable definition snapshot.
            // The head may since have been restored to a prose document.
            if r.frozen_input(l) {
                continue;
            }
            if l.hard() {
                ensure!(
                    dep.version == l.version && !self.stale.contains(&l.id),
                    "Changed input {}. Review and resubmit links.",
                    l.id
                );
                todo.push(dep);
            }
            match l.rel.as_str() {
                "proves" | "refutes" | "requires" => ensure!(
                    matches!(r.kind.as_str(), "proof" | "argument") && dep.is_goal(),
                    "{} must link an argument or proof to a statement or problem",
                    l.rel
                ),
                "uses" => ensure!(
                    matches!(
                        r.kind.as_str(),
                        "proof" | "definition" | "statement" | "problem"
                    ) && (dep.kind == "definition" || r.kind == "proof" && dep.kind == "proof"),
                    "uses expects a Lean definition, or a reusable proof in a proof"
                ),
                "input" => ensure!(
                    !matches!(
                        r.kind.as_str(),
                        "proof" | "definition" | "statement" | "problem"
                    ),
                    "Use inspired_by for computational origins of formal results"
                ),
                _ => {}
            }
        }
        if r.kind == "proof" || r.kind == "argument" {
            ensure!(
                r.refs("proves").count() + r.refs("refutes").count() == 1,
                "Link to exactly one goal with proves or refutes"
            );
            if r.kind == "proof" {
                for l in r
                    .links
                    .iter()
                    .filter(|l| matches!(l.rel.as_str(), "requires" | "proves" | "refutes"))
                {
                    ensure!(
                        !self.get(&l.id)?.formal.trim().is_empty(),
                        "Set a formal proposition on {} first",
                        l.id
                    )
                }
            }
            let target = r.target().context("Missing proof target")?;
            ensure!(
                !r.refs("requires").any(|l| l.id == target.id),
                "A goal cannot be its own premise"
            );
        }
        let mut seen = HashSet::new();
        while let Some(dep) = todo.pop() {
            ensure!(dep.id != r.id, "Circular dependency involving {}", r.id);
            if seen.insert(&dep.id) {
                for l in dep
                    .links
                    .iter()
                    .filter(|l| l.hard() && !dep.frozen_input(l))
                {
                    todo.push(self.get(&l.id)?)
                }
            }
        }
        Ok(())
    }
}
