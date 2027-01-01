//! The opening question is immutable. The first formalization needs no
//! ceremony, but replacing a formal claim requires an explicit decision.
use super::Store;
use anyhow::{Result, ensure};
use rusqlite::{OptionalExtension, params};

use serde_json::{Value, json};

// Only an explicit rejection concerns the submitted proof. An error while
// reading the opening or its acceptance history is a storage failure.
#[derive(Debug)]
struct ObjectiveRejected(String);

impl std::fmt::Display for ObjectiveRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ObjectiveRejected {}

impl Store {
    pub(crate) fn objective_rejected(error: &anyhow::Error) -> bool {
        error.is::<ObjectiveRejected>()
    }

    // Report source changes, never infer logical equivalence from text.
    pub(crate) fn objective_review(&self, root: &str) -> Result<Value> {
        let opening = self.record(root, root, 1)?;
        let current = self.record(root, root, self.head_revision(root, root)?)?;
        let accepted = self
            .accepted_objective(root, current.version)?
            .filter(|_| !current.formal().is_empty());
        let mut changes = Vec::new();
        let mut previous = None::<crate::Record>;
        let mut stmt=self.db.prepare("SELECT root,id,revision,version,data FROM records WHERE root=?1 AND id=?1 AND revision=version ORDER BY revision")?;
        let mut rows = stmt.query([root])?;
        while let Some(row) = rows.next()? {
            let next = self.decode_record(row)?;
            if let Some(old) = previous {
                let mut review = Vec::new();
                if next.formal() != old.formal() {
                    review.push("statement (check domains, quantifiers and hypotheses)");
                }
                if next.modules() != old.modules() {
                    review.push("imports");
                }
                let inputs = |r: &crate::Record| {
                    r.refs("uses")
                        .map(|l| (l.id.clone(), l.version))
                        .collect::<Vec<_>>()
                };
                if inputs(&next) != inputs(&old) {
                    review.push("definition pins");
                }
                if !review.is_empty() {
                    changes.push(json!({"from":old.revision,"to":next.revision,"previous":old.formal(),"formal":next.formal(),"review":review}));
                }
            }
            previous = Some(next);
        }
        Ok(
            json!({"root":root,"opening":{"title":opening.title,"text":opening.content,"formal":opening.formal()},
         "current":current.formal(),"modules":current.modules(),"inputs":current.references(),
         "acceptedRevision":accepted.map(|a|a.1),"acceptedFormal":accepted.map(|_|current.formal()),
         "matchesOpening":self.matches_opening(root,current.version)?,"changes":changes,
         "correspondence":"Human review required. Lean checks the formal theorem only."}),
        )
    }

    /// Lean can bind a supplied formal question exactly. For an opening in
    /// prose, fidelity of the accepted translation remains the author's job.
    /// Compare full records, never potentially abbreviated browser previews.
    pub(crate) fn matches_opening(&self, root: &str, version: i64) -> Result<bool> {
        if version == 1 {
            return Ok(true);
        }
        let original = self.record(root, root, 1)?;
        Ok(
            original.formal().is_empty()
                || original.same_inputs(&self.record(root, root, version)?),
        )
    }

    pub(crate) fn require_opening(&self, root: &str, version: i64) -> Result<()> {
        ensure!(
            self.matches_opening(root, version)?,
            ObjectiveRejected("The Lean target differs from the original formal objective. Resolve the original claim to finalize. Use certify:true and export for a revised statement.".into())
        );
        Ok(())
    }

    pub(crate) fn require_accepted_objective(
        &self,
        root: &str,
        version: i64,
    ) -> Result<(&'static str, i64)> {
        if let Some(accepted) = self.accepted_objective(root, version)? {
            return Ok(accepted);
        }
        let head = self.head_revision(root, root)?;
        anyhow::bail!(ObjectiveRejected(format!(
            "The formal objective changed. Review the opening question and revised target. To accept it, check the root with pin:true using {}",
            serde_json::json!({"op":"check","root":root,"id":root,"revision":head,"pin":true})
        )));
    }

    /// Suggestions, queue admission and publication share this decision.
    /// Missing consent is an expected state, distinct from a storage error.
    pub(crate) fn accepted_objective(
        &self,
        root: &str,
        version: i64,
    ) -> Result<Option<(&'static str, i64)>> {
        if version == 1 {
            return Ok(Some(("original", 1)));
        }
        // Include even a formal statement later cleared back to prose. Skip
        // label edits, which preserve the version of the earlier statement.
        let mut earlier = self.db.prepare_cached(
            "SELECT root,id,revision,version,data FROM records
             WHERE root=?1 AND id=?1 AND revision<?2 AND revision=version
             ORDER BY revision DESC",
        )?;
        let mut rows = earlier.query(params![root, version])?;
        while let Some(row) = rows.next()? {
            if self.decode_record(row)?.formal().trim().is_empty() {
                continue;
            }
            // Only a successful explicit pin of the root carries both
            // objectiveVersion and 'valid'. An implicit seal from an older
            // proof is insufficient even when its elaborated hash matches.
            let accepted: Option<i64> = self
                .db
                .query_row(
                    "SELECT json_extract(metadata,'$.revision') FROM jobs
                 WHERE root=?1 AND subject=?1 AND version=?2 AND lane='lean'
                   AND status='finished' AND json_extract(metadata,'$.outcome')='valid'
                   AND json_extract(metadata,'$.objectiveVersion')=?2
                   AND json_extract(metadata,'$.scratch') IS NOT 1
                 ORDER BY rowid LIMIT 1",
                    params![root, version],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(revision) = accepted else {
                return Ok(None);
            };
            ensure!(revision >= version, "Invalid accepted objective revision");
            return Ok(Some(("revised", revision)));
        }
        Ok(Some(("firstFormalization", version)))
    }
}
