//! Domain constraints applied before each revision is appended.
use super::{Graph, KINDS, Link, Record};
use crate::{lean::identifier, store::Store};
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

impl Link {
    /// Validation and planning read this immutable revision even when the
    /// current head has since been restored to an ordinary document.
    pub(crate) fn frozen_definition(&self, db: &Store, root: &str) -> Result<Record> {
        let def = db.record(root, &self.id, self.revision)?;
        ensure!(
            self.rel == "uses" && def.kind == "definition" && def.version == self.version,
            "Invalid objective definition {} at revision {}",
            self.id,
            self.revision
        );
        Ok(def)
    }
}

impl Graph {
    pub(super) fn validate(&self, db: &Store, r: &Record, old: Option<&Record>) -> Result<()> {
        r.validate_fields()?;
        let mut todo = Vec::new();
        let mut conclusion = None;
        for l in &r.links {
            if r.frozen_input(l) {
                if !old.is_some_and(|prev| prev.frozen_input(l) && prev.links.contains(l)) {
                    self.current_input(l)?;
                }
                l.frozen_definition(db, &r.root)?;
                continue;
            }
            if !l.hard() {
                self.get(&l.id)?;
                continue;
            }
            let dep = self.current_input(l)?;
            todo.push(dep);
            match l.rel.as_str() {
                "uses" => ensure!(
                    r.is_lean()
                        && (dep.kind == "definition" || r.kind == "proof" && dep.kind == "proof"),
                    "uses expects a Lean definition, or a reusable proof in a proof"
                ),
                "input" => {
                    ensure!(
                        !r.is_lean(),
                        "Use inspired_by for computational origins of formal results"
                    );
                    if dep.kind == "experiment" {
                        ensure!(
                            db.latest(dep)?.is_some_and(|j| j["outcome"] == "finished"),
                            "Run experiment {} successfully before using it as input. Use inspired_by for a research lead.",
                            l.id
                        );
                    }
                }
                _ => {
                    ensure!(
                        l.is_claim()
                            && matches!(r.kind.as_str(), "proof" | "argument")
                            && dep.is_goal(),
                        "{} must link an argument or proof to a statement or problem",
                        l.rel
                    );
                    ensure!(
                        r.kind != "proof" || !dep.formal.trim().is_empty(),
                        "Set a formal proposition on {} first for a Lean proof. For a prose proof, use role \"argument\" without kind \"proof\".",
                        l.id
                    );
                    if l.is_conclusion() {
                        ensure!(
                            conclusion.is_none(),
                            "Link to exactly one goal with proves or refutes"
                        );
                        conclusion = Some(l);
                    }
                }
            }
        }
        if matches!(r.kind.as_str(), "proof" | "argument") {
            let target = conclusion.context("Link to exactly one goal with proves or refutes")?;
            ensure!(
                !r.refs("requires").any(|l| l.id == target.id),
                "A goal cannot be its own premise"
            );
        }
        let mut seen = HashSet::new();
        while let Some(dep) = todo.pop() {
            ensure!(dep.id != r.id, "Circular dependency involving {}", r.id);
            if seen.insert(&dep.id) {
                for l in dep.live_inputs() {
                    todo.push(self.get(&l.id)?)
                }
            }
        }
        Ok(())
    }
}
