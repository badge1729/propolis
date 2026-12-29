//! Domain constraints applied before each revision is appended.
use super::{Graph, Kind, Link, Record};
use crate::{lean::identifier, store::Store};
use anyhow::{Context, Result, ensure};
use std::collections::HashSet;

impl Record {
    fn validate_fields(&self) -> Result<()> {
        ensure!(
            !self.title.trim().is_empty() && self.title.len() <= 1024,
            "Provide a title up to 1024 bytes"
        );
        if self.kind == Kind::Program {
            ensure!(
                !matches!(self.language.as_str(), "gp" | "z3")
                    || self.refs("input").next().is_none(),
                "GP and Z3 programs require self-contained source"
            );
            ensure!(
                crate::experiment::LANGUAGES.contains(&self.language.as_str()),
                "Unsupported program language"
            )
        } else {
            ensure!(
                self.language.is_empty()
                    || self.language == "lean"
                        && matches!(self.kind, Kind::Proof | Kind::Definition),
                "language belongs to experiments"
            )
        }
        if let Some(witness) = &self.witness {
            ensure!(
                serde_json::to_vec(witness)?.len() <= 4096,
                "A witness must fit within 4096 bytes"
            );
            ensure!(
                self.kind == Kind::Program
                    && matches!(self.tag.as_str(), "counterexample" | "retest")
                    && !self.scope.trim().is_empty(),
                "A witness requires a program, a statement input and an explicit scope"
            );
            ensure!(
                self.refs("input").next().is_some(),
                "Supply the tested statement as the first input"
            );
        }
        if !self.is_goal() {
            ensure!(
                self.formal.is_empty() && self.modules.is_empty(),
                "Set the formal proposition and modules on a problem or statement"
            )
        }
        if !self.name.is_empty() {
            ensure!(
                self.kind == Kind::Proof && identifier(&self.name),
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
            self.rel == "uses" && def.kind == Kind::Definition && def.version == self.version,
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
                "uses" => {
                    ensure!(
                        r.is_lean(),
                        "Use inputs for the ordered records a program receives on stdin"
                    );
                    if r.kind == Kind::Proof && dep.is_goal() {
                        anyhow::bail!(
                            "{} is a statement. Use its proof ID in uses, or list the statement in requires to prove a conditional result.",
                            dep.id
                        );
                    }
                    ensure!(
                        dep.kind == Kind::Definition
                            || r.kind == Kind::Proof && dep.kind == Kind::Proof,
                        "Lean dependencies must be definitions or, inside proofs, helper proofs. {} is a {}. Use related for background only.",
                        dep.id,
                        dep.kind.as_str()
                    );
                }
                "input" => {
                    ensure!(
                        !r.is_lean(),
                        "Lean records cannot depend on experimental evidence. List Lean helpers in uses or background in related."
                    );
                    if r.witness.is_some() && r.refs("input").next() == Some(l) {
                        ensure!(dep.is_goal(), "A witness must test a statement");
                    }
                    if dep.kind == Kind::Program {
                        ensure!(
                            db.latest(dep)?.is_some_and(|j| j["outcome"] == "finished"),
                            "Run experiment {} successfully before using it as input. Use related for a research lead.",
                            l.id
                        );
                    }
                }
                _ => {
                    ensure!(
                        l.is_claim()
                            && matches!(r.kind, Kind::Proof | Kind::Argument)
                            && dep.is_goal(),
                        "{} must link an argument or proof to a statement or problem",
                        l.rel
                    );
                    ensure!(
                        r.kind != Kind::Proof || !dep.formal.trim().is_empty(),
                        "Set a formal proposition on {} first for a Lean proof. For a prose argument, use a document with a target.",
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
        if matches!(r.kind, Kind::Proof | Kind::Argument) {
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
