//! Stage outside the writer lock, then commit only the current certificate.
use crate::{
    Record, Workspace,
    model::Live,
    publication::{Manuscript, Package},
    store::Store,
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

impl Workspace {
    pub(super) fn finalize(
        &self,
        proof: &Record,
        job: &str,
        manuscript: Option<Manuscript>,
        timeout_ms: Option<u64>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value> {
        let verified = self
            .await_certificate(
                proof,
                job,
                crate::certification_wait_ms(timeout_ms),
                cancelled,
            )
            .map_err(super::ReplayFailure::error)?;
        let shared = &self.shared;
        let env = &verified.environment;
        let live = Live {
            epoch: &shared.epoch,
            environment: &|| Ok(env),
        };
        // A manuscript can change while Lean is checking. Catch that before
        // starting Lake or TeX and repeat the same check at publication.
        let current = || -> Result<_> {
            let state = shared.lock();
            ensure!(!state.stopping, "Workspace closing");
            ensure!(!cancelled(), "Publication cancelled");
            if let Some(paper) = &manuscript {
                paper.check_current(&state.db)?;
            }
            Ok(state)
        };
        let cert = current()?.db.with_certificate(
            &proof.root,
            &proof.id,
            proof.revision,
            live,
            Some(job),
            Store::render_export,
        )?;
        ensure!(
            cert.receipt.verification.identity == verified,
            "The certified source changed before publication"
        );
        let package = Package::build(&shared.project, &cert, manuscript.as_ref(), cancelled)?;
        let validated = || -> Result<_> {
            ensure!(
                shared.fingerprint(cancelled)? == *env,
                "Lean project changed while packaging"
            );
            let state = current()?;
            state.db.with_certificate(
                &proof.root,
                &proof.id,
                proof.revision,
                live,
                Some(job),
                |_, _, selected, _| {
                    ensure!(
                        selected.verification.identity == verified,
                        "The certified source changed during publication"
                    );
                    Ok(())
                },
            )?;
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
        let mut reply = json!({
            "status":"finalized","verdict":export.status,
            "root":proof.root,"id":proof.id,"revision":proof.revision,
            "file":dir.join(package.format.proof()), "receipt":dir.join(package.format.receipt()),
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
