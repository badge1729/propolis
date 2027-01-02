//! Stage outside the writer lock, then commit only the current certificate.
use crate::{
    Record, Workspace,
    model::Live,
    publication::{Manuscript, Package},
    store::Store,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::{Shared, State};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

// Publication is a continuation of a certification, never new proof evidence.
// Keep bounded replies in the project service, not in transferable archives.
pub(super) struct Publication {
    id: String,
    root: String,
    answer: Option<Result<Value, crate::Failure>>,
}

impl Publication {
    pub(super) fn answer(&self) -> Result<Option<Value>> {
        self.answer.clone().transpose().map_err(Into::into)
    }
}

#[cfg(test)]
#[test]
fn all_finalize_wait_modes_share_one_limit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ws = Workspace::open(dir.path(), false)?;
    let root =
        ws.handle(json!({"op":"open","objective":"Identity","formal":"True"}))?["root"].clone();
    ws.shared.lock().publications = (0..4)
        .map(|i| Publication {
            id: format!("publication:{i}"),
            root: root.as_str().unwrap().into(),
            answer: None,
        })
        .collect();
    for mut request in [json!({}), json!({"waitMs":1}), json!({"wait":false})] {
        request["op"] = json!("finalize");
        request["id"] = json!("@1");
        let error = ws.handle(request).unwrap_err();
        assert!(error.to_string().contains("Four publications"), "{error:#}");
    }
    Ok(())
}

impl State {
    pub(super) fn check_publication_capacity(&self) -> Result<()> {
        ensure!(
            self.publications
                .iter()
                .filter(|p| p.answer.is_none())
                .count()
                < 4,
            "Four publications are already running. Wait for one to finish."
        );
        Ok(())
    }

    pub(super) fn publication(&self, root: Option<&str>, id: &str) -> Result<&Publication> {
        let task = self.publications.iter().find(|p| p.id == id).context(
            "Publication is no longer tracked. Check dist/propolis before finalizing again.",
        )?;
        ensure!(
            root.is_none_or(|r| r == task.root),
            "Publication belongs to another investigation"
        );
        Ok(task)
    }
}

impl Workspace {
    pub(super) fn start_publication(
        &self,
        state: &mut State,
        proof: Record,
        job: String,
        manuscript: Option<Manuscript>,
        timeout: Option<u64>,
    ) -> Result<String> {
        let id = format!("publication:{}", uuid::Uuid::new_v4());
        let ticket = id.clone();
        let shared = self.shared.clone();
        let root = proof.root.clone();
        let flag = Arc::new(AtomicBool::new(false));
        let cancel = flag.clone();
        // Registration and completion both take the writer lock. Shutdown
        // cannot miss the worker, even when a caller disconnects immediately.
        let worker = std::thread::Builder::new()
            .name("propolis-publication".into())
            .spawn(move || {
                let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    shared.finalize(&proof, &job, manuscript, timeout, &|| {
                        cancel.load(Ordering::Acquire)
                    })
                }))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Publication worker failed")))
                .map_err(crate::Failure::from);
                let mut state = shared.lock();
                state.running.remove(&ticket);
                if let Some(task) = state.publications.iter_mut().find(|p| p.id == ticket) {
                    task.answer = Some(answer);
                }
                shared.ready.notify_all();
            })?;
        let mut workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
        workers.retain(|w| !w.is_finished());
        workers.push(worker);
        if state.publications.len() >= 64
            && let Some(i) = state.publications.iter().position(|p| p.answer.is_some())
        {
            state.publications.remove(i);
        }
        state.running.insert(id.clone(), flag);
        state.publications.push(Publication {
            id: id.clone(),
            root,
            answer: None,
        });
        Ok(id)
    }
}

impl Shared {
    pub(super) fn publication_reply(
        &self,
        q: &crate::protocol::Query,
        id: &str,
        timeout: Option<u64>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value> {
        self.wait_for(timeout, cancelled, |state, _, expired| {
            let task = state.publication(q.root.as_deref(), id)?;
            if let Some(answer) = task.answer()? {
                return Ok(Some(answer));
            }
            Ok(expired.then(|| {
                crate::reading::pending(
                    json!({"root":task.root}),
                    &task.root,
                    id,
                    crate::store::Phase::Running,
                    q,
                )
            }))
        })
    }

    fn finalize(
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
        let shared = self;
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
