//! Stage outside the writer lock, then commit only the current certificate.
use crate::{
    Record, Workspace, lean,
    publication::{Manuscript, Package},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

impl Workspace {
    pub(super) fn finalize(
        &self,
        proof: &Record,
        job: &str,
        manuscript: Option<Manuscript>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value> {
        let verified = self
            .await_certificate(proof, job, cancelled)
            .map_err(super::ReplayFailure::error)?;
        let shared = &self.shared;
        let env = &verified.identity.environment;
        let current = |db: &crate::store::Store| {
            db.certified(
                &proof.root,
                &proof.id,
                proof.revision,
                &shared.epoch,
                env,
                Some(job),
            )
        };
        let cert = current(&shared.lock().db)?;
        ensure!(
            cert.receipt.verification.identity == verified.identity,
            "The certified source changed before publication"
        );
        let package = Package::build(&shared.project, &cert, manuscript.as_ref(), cancelled)?;
        ensure!(!cancelled(), "Publication cancelled");
        ensure!(
            lean::fingerprint(&shared.project)? == *env,
            "Lean project changed while packaging"
        );
        let validated = || -> Result<_> {
            let state = shared.lock();
            ensure!(!state.stopping, "Workspace closing");
            if let Some(paper) = &manuscript {
                paper.check_current(&state.db, &proof.root)?;
            }
            current(&state.db)?;
            ensure!(!cancelled(), "Publication cancelled");
            Ok(state)
        };
        let (dir, created) = {
            let _guard = validated()?;
            package.publish(&shared.project)?
        };
        if !created {
            package.compare(&dir, cancelled)?;
            drop(validated()?);
        }
        let export = cert.receipt;
        let receipt = if manuscript.is_some() {
            "verification/Receipt.json"
        } else {
            "Proof.json"
        };
        let mut reply = json!({
            "status":"finalized","verdict":export.status,
            "root":proof.root,"id":proof.id,"revision":proof.revision,
            "file":dir.join(package.proof), "receipt":dir.join(receipt),
            "originalObjective":export.original_objective,
            "acceptedObjective":export.accepted_objective,"review":export.review,
            "verification":export.verification,"job":job
        });
        if let Some(paper) = manuscript {
            reply["pdf"] = json!(dir.join("Paper.pdf"));
            reply["directory"] = json!(dir);
            reply["format"] = json!(package.format);
            reply["comparator"] = json!(package.comparator);
            reply["paper"] = paper.pin();
        }
        Ok(reply)
    }
}
