//! Domain constraints applied before each revision is appended.
use super::{Graph, Kind, Link, Record};
use crate::{lean::identifier, store::Store};
use anyhow::{Context, Result, ensure};
use std::collections::{HashMap, HashSet};

// The archive nests a witness under attempt.request.inputs[0].witness.
// Leave room for those five containers within serde_json's 127-level limit.
pub(crate) fn check_witness_depth(value: &serde_json::Value) -> Result<()> {
    use serde_json::Value;
    fn fits(v: &Value, left: usize) -> bool {
        match v {
            Value::Array(items) => left > 0 && items.iter().all(|v| fits(v, left - 1)),
            Value::Object(items) => left > 0 && items.values().all(|v| fits(v, left - 1)),
            _ => true,
        }
    }
    ensure!(fits(value, 122), "A witness can nest at most 122 levels");
    Ok(())
}

impl Record {
    fn validate_fields(&self) -> Result<()> {
        ensure!(
            !self.title.trim().is_empty() && self.title.len() <= 1024,
            "Provide a title up to 1024 bytes"
        );
        if self.kind() == Kind::Program {
            ensure!(
                !matches!(self.language(), "gp" | "z3") || self.refs("input").next().is_none(),
                "GP and Z3 programs require self-contained source"
            );
            ensure!(
                crate::experiment::LANGUAGES.contains(&self.language()),
                "Unsupported program language"
            )
        }
        if let Some(witness) = self.witness() {
            ensure!(
                serde_json::to_vec(witness)?.len() <= 4096,
                "A witness must fit within 4096 bytes"
            );
            ensure!(
                !self.scope.trim().is_empty(),
                "A witness requires an explicit scope"
            );
            ensure!(
                self.refs("input").next().is_some(),
                "Supply the tested statement as the first input"
            );
        }
        if !self.name().is_empty() {
            ensure!(
                identifier(self.name()),
                "Only a proof may have a Lean declaration name"
            )
        }
        ensure!(
            self.modules().iter().all(|m| identifier(m)),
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
            self.rel == "uses" && def.kind() == Kind::Definition && def.version == self.version,
            "Invalid objective definition {} at revision {}",
            self.id,
            self.revision
        );
        Ok(def)
    }
}

impl Kind {
    pub(super) fn check_change(self, next: Self) -> Result<()> {
        ensure!(
            self == next
                || (matches!(self, Self::Document | Self::Argument)
                    && !matches!(next, Self::Problem | Self::Program)),
            "Only a document can become a statement, definition or proof"
        );
        Ok(())
    }
}

impl Graph {
    pub(super) fn validate(
        &self,
        db: &Store,
        r: &Record,
        old: Option<&Record>,
        program_ready: impl Fn(&Record) -> Result<bool>,
    ) -> Result<()> {
        ensure!(r.links.len() <= 512, "Too many links");
        let mut links = HashSet::new();
        r.validate_fields()?;
        let mut todo = Vec::new();
        let mut conclusion = None;
        for l in &r.links {
            ensure!(
                super::RELS.contains(&l.rel.as_str()),
                "Unknown relationship {}",
                l.rel
            );
            ensure!(
                links.insert((&l.rel, &l.id)),
                "Repeated {} link to {}",
                l.rel,
                l.id
            );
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
                    if r.kind() == Kind::Proof && dep.is_goal() {
                        anyhow::bail!(
                            "{} is a statement. Use its proof ID in uses, or list the statement in requires to prove a conditional result.",
                            dep.id
                        );
                    }
                    ensure!(
                        dep.kind() == Kind::Definition
                            || r.kind() == Kind::Proof && dep.kind() == Kind::Proof,
                        "Lean dependencies must be definitions or, inside proofs, helper proofs. {} is a {}. Use related for background only.",
                        dep.id,
                        dep.kind().as_str()
                    );
                }
                "input" => {
                    ensure!(
                        !r.is_lean(),
                        "Lean records cannot depend on experimental evidence. List Lean helpers in uses or background in related."
                    );
                    if r.witness().is_some() && r.refs("input").next() == Some(l) {
                        ensure!(dep.is_goal(), "A witness must test a statement");
                    }
                    if dep.kind() == Kind::Program {
                        ensure!(
                            program_ready(dep)?,
                            "Run experiment {} successfully before using it as input. Use related for a research lead.",
                            l.id
                        );
                    }
                }
                _ => {
                    ensure!(
                        l.is_claim()
                            && matches!(r.kind(), Kind::Proof | Kind::Argument)
                            && dep.is_goal(),
                        "{} must link an argument or proof to a statement or problem",
                        l.rel
                    );
                    ensure!(
                        r.kind() != Kind::Proof || !dep.formal().trim().is_empty(),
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
        if matches!(r.kind(), Kind::Proof | Kind::Argument) {
            let target = conclusion.context("Link to exactly one goal with proves or refutes")?;
            ensure!(
                !r.refs("requires").any(|l| l.id == target.id),
                "A goal cannot be its own premise"
            );
        }
        // A new id cannot occur in the existing graph.
        if old.is_none() && !self.ids.contains_key(&r.id) {
            return Ok(());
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

// Only keep the head at this point in history. An edit invalidates its
// consumers until each is revised, without rescanning unrelated records.
#[derive(Default)]
pub(crate) struct History {
    pub graph: Graph,
    pub finished: HashSet<(String, i64)>,
    pub sealed: bool,
    users: Vec<HashSet<usize>>,
    restores: HashMap<String, RestoreIndex>,
}

// Version 2 restore events omit the source revision. Only index an object's
// history when it has a restore, and index each earlier revision at most once.
#[derive(Default)]
struct RestoreIndex {
    through: i64,
    revisions: HashMap<u64, Vec<i64>>,
}

// Only historical comparisons admit the old decoder's one-read transition.
// Live edits always compare the supplied digits.
fn reloaded(mut saved: Record) -> Option<Record> {
    let crate::Body::Program {
        witness: Some(w), ..
    } = &mut saved.body
    else {
        return None;
    };
    *w = crate::compat::reloaded_witness(w)?;
    Some(saved)
}

impl RestoreIndex {
    fn contents(mut record: Record) -> Record {
        record.revision = 0;
        record.version = 0;
        record.agent.clear();
        record.updated.clear();
        record
    }

    fn check(&mut self, db: &Store, r: &Record) -> Result<()> {
        use std::hash::BuildHasher;
        let revisions = &mut self.revisions;
        for rev in self.through + 1..r.revision {
            let prior = Self::contents(db.record(&r.root, &r.id, rev)?);
            let key = revisions.hasher().hash_one(&prior);
            revisions.entry(key).or_default().push(rev);
            if let Some(old) = reloaded(prior) {
                let key = revisions.hasher().hash_one(&old);
                revisions.entry(key).or_default().push(rev);
            }
        }
        let target = Self::contents(r.clone());
        let key = revisions.hasher().hash_one(&target);
        // Hashes only narrow the lookup. Compare every field before accepting.
        for &rev in revisions.get(&key).into_iter().flatten() {
            let prior = Self::contents(db.record(&r.root, &r.id, rev)?);
            if prior == target || reloaded(prior).is_some_and(|old| old == target) {
                self.through = r.revision;
                return Ok(());
            }
        }
        anyhow::bail!("No matching prior revision for restore")
    }
}

impl History {
    pub fn admit_revision(&mut self, db: &Store, r: Record, action: &str) -> Result<()> {
        let graph = &mut self.graph;
        let index = graph.ids.get(&r.id).copied();
        let old = index.map(|i| &graph.records[i]);
        ensure!(
            match action {
                "open" => old.is_none() && r.id == r.root,
                "write" => old.is_some() || r.id != r.root,
                "restore" => old.is_some(),
                "refresh" =>
                    old.is_some_and(|p| p.kind() == Kind::Proof) && r.kind() == Kind::Proof,
                "run" => r.kind() == Kind::Program && (old.is_some() || r.tag == "retest"),
                _ => false,
            },
            "Invalid revision action {action} for {}",
            r.id
        );
        ensure!(
            (r.id == r.root) == (r.kind() == Kind::Problem)
                && (r.id == r.root || graph.ids.contains_key(&r.root)),
            "Invalid investigation root"
        );
        ensure!(
            r.revision == old.map_or(Ok(1), Record::next_revision)?
                && (r.version == r.revision
                    || old.is_some_and(|p| {
                        p.version == r.version
                            && (r.same_inputs(p)
                                || r.witness() != p.witness()
                                    && reloaded(p.clone()).is_some_and(|old| r.same_inputs(&old)))
                    })),
            "Invalid history for {} revision {}",
            r.id,
            r.revision
        );
        ensure!(
            !self.sealed || r.id != r.root || r.version != r.revision,
            "Changed a sealed objective"
        );
        if action == "restore" {
            self.restores
                .entry(r.id.clone())
                .or_default()
                .check(db, &r)?;
        } else if let Some(previous) = old {
            previous.kind().check_change(r.kind())?;
        }
        for link in &r.links {
            let head = graph.get(&link.id)?;
            ensure!(
                link.revision <= head.revision,
                "Future revision of {}",
                link.id
            );
            let version = if link.revision == head.revision {
                head.version
            } else {
                db.record(&r.root, &link.id, link.revision)?.version
            };
            ensure!(
                version == link.version,
                "Invalid historical pin to {}",
                link.id
            );
        }
        graph.validate(db, &r, old, |dep| {
            Ok(self.finished.contains(&(dep.id.clone(), dep.version)))
        })?;
        let i = index.unwrap_or(graph.records.len());
        if let Some(previous) = old {
            if previous.version != r.version {
                let mut pending = vec![i];
                while let Some(changed) = pending.pop() {
                    for &user in &self.users[changed] {
                        if graph.stale.insert(graph.records[user].id.clone()) {
                            pending.push(user);
                        }
                    }
                }
            }
            graph.stale.remove(&r.id);
            for link in previous.live_inputs() {
                self.users[graph.ids[&link.id]].remove(&i);
            }
        } else {
            graph.ids.insert(r.id.clone(), i);
            self.users.push(HashSet::new());
        }
        for link in r.live_inputs() {
            self.users[graph.ids[&link.id]].insert(i);
        }
        if index.is_some() {
            graph.records[i] = r;
        } else {
            graph.records.push(r);
        }
        Ok(())
    }
}
