//! A proof body may change without changing the theorem it supplies.
//! Keep the recorded inputs immutable until a consumer is actually rebuilt.
use super::{Draft, Graph, Kind, Link, Record};
use crate::{now, store::Store};
use anyhow::{Result, bail, ensure};
use std::collections::HashSet;

impl Graph {
    // Lean sees transitive declarations too. A teammate may have repinned
    // an intermediate helper before we rebuild its consumers. Compare each
    // changed historical version to its current head once across all paths.
    fn incompatible_input(
        &self,
        db: &Store,
        pin: &Link,
        compared: &mut HashSet<(usize, i64)>,
    ) -> Result<Option<&Record>> {
        let mut pending = vec![pin.clone()];
        while let Some(pin) = pending.pop() {
            let head = self.get(&pin.id)?;
            if pin.rel != "uses" || head.kind != Kind::Proof {
                return Ok(Some(head));
            }
            if head.version == pin.version || !compared.insert((self.ids[&pin.id], pin.version)) {
                continue;
            }
            let old = db.record(&head.root, &pin.id, pin.revision)?;
            if old.kind != Kind::Proof
                || old.version != pin.version
                || old.lean_name() != head.lean_name()
                || old.live_inputs().count() != head.live_inputs().count()
            {
                return Ok(Some(head));
            }
            for (before, after) in old.live_inputs().zip(head.live_inputs()) {
                if before.rel != after.rel || before.id != after.id {
                    return Ok(Some(head));
                }
                if before.version != after.version {
                    pending.push(before.clone());
                }
            }
        }
        Ok(None)
    }

    /// Compute the affected proof closure in dependency order. The planner
    /// also serves read-only suggestions, so a read can never update a pin.
    pub(super) fn refresh_order(
        &self,
        db: &Store,
        subject: &Record,
        edit: Option<&Draft>,
    ) -> Result<Vec<usize>> {
        let mut order = Vec::new();
        let mut seen = HashSet::new();
        let mut compared = HashSet::new();
        let mut stack = vec![(subject, false)];
        while let Some((proof, done)) = stack.pop() {
            let index = self.ids[&proof.id];
            if done {
                order.push(index);
                continue;
            }
            if !self.stale.contains(&proof.id) || !seen.insert(index) {
                continue;
            }
            ensure!(
                proof.kind == Kind::Proof,
                "{} has changed inputs. Review its links.",
                proof.id
            );
            stack.push((proof, true));
            for pin in proof.live_inputs() {
                if proof.id == subject.id && edit.is_some_and(|d| !d.retains_use(pin)) {
                    // The normal edit validator checks the replacement links.
                    continue;
                }
                let head = self.get(&pin.id)?;
                let stale = self.stale.contains(&head.id);
                if !stale && head.version == pin.version {
                    continue;
                }
                if let Some(changed) = self.incompatible_input(db, pin, &mut compared)? {
                    bail!(
                        "Review revision {} of {}. Then explicitly update the link from {} to {} at revision {}.",
                        changed.revision,
                        changed.id,
                        proof.id,
                        head.id,
                        head.revision
                    );
                }
                if stale {
                    stack.push((head, false));
                }
            }
        }
        Ok(order)
    }

    /// Runs in the same transaction as job submission. Every rewritten node
    /// was already stale, so its old jobs were withdrawn by the original edit.
    /// The new material versions start without any verification receipts.
    pub(crate) fn prepare_proof(
        &mut self,
        db: &Store,
        id: &str,
        edit: Option<&Draft>,
    ) -> Result<Record> {
        let subject = self.get(id)?;
        if subject.kind != Kind::Proof || !self.stale.contains(id) {
            return Ok(subject.clone());
        }
        for index in self.refresh_order(db, subject, edit)? {
            let mut proof = self.records[index].clone();
            let pending = edit.filter(|_| proof.id == id);
            for pin in &mut proof.links {
                if pin.rel == "uses" && pending.is_none_or(|d| d.retains_use(pin)) {
                    let dep = self.current(&pin.id)?;
                    if pin.version != dep.version {
                        pin.revision = dep.revision;
                        pin.version = dep.version;
                    }
                }
            }
            // Fold refreshed inputs into the author's edit in a single revision.
            if pending.is_some() {
                return Ok(proof);
            }
            proof.revision = proof.next_revision()?;
            proof.version = proof.revision;
            proof.updated = now();
            proof.legacy_result = None;
            db.append(&proof, "refresh")?;
            self.stale.remove(&proof.id);
            self.records[index] = proof;
        }
        Ok(self.current(id)?.clone())
    }
}
