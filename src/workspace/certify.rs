//! Only this path promotes checked evidence to a current, exportable theorem.
use crate::{
    Record, Workspace, lean,
    model::{Graph, Verdict, require_revision},
    protocol::Query,
    store::Store,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

/// Only an actual Lean verdict justifies checking a smaller batch.
pub(crate) enum ReplayFailure {
    Proof { message: String, diagnostics: Value },
    Input(anyhow::Error),
    System(anyhow::Error),
}

impl From<anyhow::Error> for ReplayFailure {
    fn from(error: anyhow::Error) -> Self {
        Self::System(error)
    }
}

impl ReplayFailure {
    pub(super) fn error(self) -> anyhow::Error {
        match self {
            Self::Proof { message, .. } => anyhow::Error::msg(message),
            Self::Input(e) | Self::System(e) => e,
        }
    }
}

pub(crate) struct Certificate {
    pub source: String,
    pub challenge: Option<String>,
    pub receipt: Export,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Export {
    pub root: String,
    pub id: String,
    pub revision: i64,
    version: i64,
    pub status: Verdict,
    pub verification: crate::evidence::Verification,
    pub original_objective: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted_objective: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<Value>,
    links: Value,
    inputs: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    proof_trace: Option<Value>,
}

impl Store {
    pub(super) fn export(&self, root: &str, q: &Query, epoch: &str, env: &str) -> Result<Value> {
        let published = self.certified(
            root,
            q.id()?,
            q.revision.context("Provide revision")?,
            epoch,
            env,
            q.job.as_deref(),
        )?;
        let mut reply = serde_json::to_value(published.receipt)?;
        reply["source"] = published.source.into();
        Ok(reply)
    }

    pub(super) fn certified(
        &self,
        root: &str,
        id: &str,
        revision: i64,
        epoch: &str,
        env: &str,
        job: Option<&str>,
    ) -> Result<Certificate> {
        // Finalization also needs competing conclusions about the root.
        let publish = job.is_some();
        let focus = if publish { root } else { id };
        let graph = Graph::new(self.focused(root, focus)?);
        let record = graph.current(id)?;
        require_revision(revision, record)?;
        // A later ordinary check can affect the display but never supply
        // publication data. A newer certification supersedes an older one.
        let cert = record
            .verified_certificate(self, epoch, env)?
            .context("Check this proof revision with certify:true before export")?;
        ensure!(
            job.is_none_or(|id| cert.id == id),
            "A newer certification superseded this request. Inspect it before publishing."
        );
        let mut receipt = cert.verification;
        let conclusion = record.conclusion(true)?;
        receipt.claim = Some(conclusion.claim());
        let (link, verdict) = (conclusion.target, conclusion.verdict);
        let accepted = if let Some((status, revision)) =
            record.accepted_evidence(self, &receipt.identity)?
        {
            let goal = self.record(root, root, revision)?;
            ensure!(
                goal.version == link.version,
                "Accepted objective version mismatch"
            );
            receipt.objective_status = Some(status.into());
            receipt.objective_revision = Some(revision);
            Some(json!({
                "root":root,"id":root,"revision":revision, "version":goal.version, "title":goal.title,
                "content":goal.content, "formal":goal.formal(), "modules":goal.modules(),
                "links":goal.references()
            }))
        } else {
            None
        };
        if publish {
            ensure!(
                accepted.is_some(),
                "Expected an unconditional root proof or refutation"
            );
            self.require_opening(root, link.version)?;
            // Judge the selected theorem by this exact certificate even if
            // another client has since started an ordinary check of it.
            for other in graph
                .records
                .iter()
                .filter(|r| r.objective_target().is_some_and(|t| t.rel != link.rel))
            {
                if graph.stale.contains(&other.id) {
                    continue;
                }
                ensure!(
                    other.live_proof(self, epoch, env)?.is_none(),
                    "Conflicting Lean result on {}. Review it before finalizing.",
                    other.id
                );
            }
        }
        let original = self.record(root, root, 1)?;
        Ok(Certificate {
            source: cert.source,
            challenge: cert.challenge,
            receipt: Export {
                root: root.to_owned(),
                id: id.to_owned(),
                revision,
                version: record.version,
                status: verdict,
                verification: receipt,
                original_objective: json!({"title":original.title,"content":original.content,"formal":original.formal(),"modules":original.modules()}),
                review: accepted
                    .as_ref()
                    .map(|_| self.objective_review(root))
                    .transpose()?,
                accepted_objective: accepted,
                links: json!(record.references()),
                inputs: cert.inputs,
                proof_trace: cert.trace,
            },
        })
    }
}

impl Workspace {
    pub(super) fn await_certificate(
        &self,
        proof: &Record,
        job: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<crate::evidence::Verification, ReplayFailure> {
        // Queue time is independent of the Lean execution timeout.
        let mut done = self.wait(
            Some(&proof.root),
            job,
            Some(60 * 60 * 1000),
            false,
            cancelled,
        )?;
        let completed = &done;
        if completed.status.active() {
            return Err(ReplayFailure::System(anyhow::anyhow!(
                "Certification wait ended. Inspect job {job} before retrying."
            )));
        }
        if !completed.checked() {
            let result = done
                .result
                .as_deref()
                .context("Missing certification result")?;
            let errors = result.diagnostics.get("errors").unwrap_or(&Value::Null);
            let reason = result
                .error
                .as_deref()
                .or_else(|| errors[0]["text"].as_str())
                .unwrap_or(result.status.name());
            let message = format!(
                "Certification of {} failed ({reason:.512}, job {job}).",
                proof.id
            );
            return Err(if completed.needs_proof_work() {
                ReplayFailure::Proof {
                    message,
                    diagnostics: errors.clone(),
                }
            } else {
                ReplayFailure::System(anyhow::Error::msg(message))
            });
        }

        let shared = &self.shared;
        let env = lean::fingerprint(&shared.project)?;
        (!cancelled()).then_some(()).context("Call cancelled")?;
        let check = done.take_result()?;
        let verified = check.validated(proof, &env, lean::Mode::Certify)?;
        verified
            .fresh_replay
            .then_some(())
            .context("Missing fresh replay")?;
        let state = shared.lock();
        (!state.stopping)
            .then_some(())
            .context("Workspace closing")?;
        proof.accepted_evidence(&state.db, &verified.identity)?;
        check
            .verification
            .context("Missing verification")
            .map_err(ReplayFailure::System)
    }

    /// The caller owns a disposable snapshot. No publication or UI operation.
    pub(crate) fn replay(
        &self,
        proof: &Record,
        chain: &[&Record],
        deadline: &crate::process::Deadline<'_>,
    ) -> Result<Option<String>, ReplayFailure> {
        let expired = || std::time::Instant::now() >= deadline.end;
        if expired() {
            return Err(ReplayFailure::System(anyhow::anyhow!(
                "Independent verification deadline exceeded"
            )));
        }
        let env = lean::fingerprint(&self.shared.project)?;
        let (saved, job) = {
            let state = self.shared.lock();
            let db = &state.db;
            let tx = db.transaction().context("Starting replay transaction")?;
            let mut graph = Graph::new(db.inputs(&proof.root, &[&proof.id])?);
            let saved = graph
                .prepare_proof(db, &proof.id, None)
                .map_err(ReplayFailure::Input)?;
            if let Some(link) = saved.objective_target() {
                db.require_opening(&saved.root, link.version)
                    .map_err(ReplayFailure::Input)?;
            }
            let mut spec = graph
                .plan(
                    db,
                    &saved,
                    Some(deadline.remaining_ms()?),
                    lean::Mode::Certify,
                )
                .map_err(ReplayFailure::Input)?;
            if !chain.is_empty() {
                spec.references = graph.references(chain)?;
            }
            let id = self.enqueue(db, &saved, &env, "verify", &spec)?;
            tx.commit().map_err(anyhow::Error::from)?;
            (saved, id)
        };
        self.shared.ready.notify_all();
        Ok(self
            .await_certificate(&saved, &job, &expired)?
            .identity
            .objective_hash)
    }
}
