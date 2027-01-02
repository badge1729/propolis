//! Only this path promotes checked evidence to a current, exportable theorem.
use crate::{
    Record, Workspace,
    evidence::VerifiedProof,
    lean,
    model::{Graph, Live, Verdict, require_revision},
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
        if Store::objective_rejected(&error) {
            Self::Input(error)
        } else {
            Self::System(error)
        }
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
        let published = self.with_certificate(
            root,
            q.id()?,
            q.revision.context("Provide revision")?,
            Live {
                epoch,
                environment: &|| Ok(env),
            },
            None,
            Self::render_export,
        )?;
        let mut reply = serde_json::to_value(published.receipt)?;
        reply["source"] = published.source.into();
        Ok(reply)
    }

    // The first read materializes an export. Rechecks validate the same
    // evidence and conflict rules without rebuilding the objective history.
    pub(super) fn with_certificate<T>(
        &self,
        root: &str,
        id: &str,
        revision: i64,
        live: Live<'_>,
        job: Option<&str>,
        read: impl FnOnce(&Self, &Record, VerifiedProof, Option<Record>) -> Result<T>,
    ) -> Result<T> {
        // Finalization also needs competing conclusions about the root.
        let publish = job.is_some();
        let focus = if publish { root } else { id };
        let graph = Graph::new(self.focused(root, focus)?);
        let record = graph.current(id)?;
        require_revision(revision, record)?;
        // A later ordinary check can affect the display but never supply
        // publication data. A newer certification supersedes an older one.
        let cert = record
            .verified_certificate(
                self,
                live.epoch,
                (live.environment)().map_err(|e| anyhow::anyhow!("{e}"))?,
            )?
            .context("Check this proof revision with certify:true before export")?;
        ensure!(
            job.is_none_or(|id| cert.id == id),
            "A newer certification superseded this request. Inspect it before publishing."
        );
        let link = record.target().context("Proof without target")?;
        let accepted = if let Some((_, revision)) = cert.accepted {
            let goal = self.record(root, root, revision)?;
            ensure!(
                goal.version == link.version,
                "Accepted objective version mismatch"
            );
            Some(goal)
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
                    other.live_proof(self, live)?.is_none(),
                    "Conflicting Lean result on {}. Review it before finalizing.",
                    other.id
                );
            }
        }
        read(self, record, cert, accepted)
    }

    pub(super) fn render_export(
        &self,
        record: &Record,
        cert: VerifiedProof,
        accepted: Option<Record>,
    ) -> Result<Certificate> {
        let root = &record.root;
        let mut receipt = cert.verification;
        let conclusion = record.conclusion(true)?;
        receipt.claim = Some(conclusion.claim());
        let accepted = accepted.map(|goal| {
            receipt.objective_status = cert.accepted.map(|(status, _)| status.into());
            receipt.objective_revision = Some(goal.revision);
            json!({
                "root":root,"id":root,"revision":goal.revision, "version":goal.version, "title":goal.title,
                "content":goal.content, "formal":goal.formal(), "modules":goal.modules(),
                "links":goal.references()
            })
        });
        let original = self.record(root, root, 1)?;
        Ok(Certificate {
            source: cert.source,
            challenge: cert.challenge,
            receipt: Export {
                root: root.to_owned(),
                id: record.id.clone(),
                revision: record.revision,
                version: record.version,
                status: conclusion.verdict,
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

impl super::Shared {
    pub(super) fn await_certificate(
        &self,
        proof: &Record,
        job: &str,
        wait_ms: u64,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<lean::ProofIdentity, ReplayFailure> {
        let mut done = self.wait(Some(&proof.root), job, Some(wait_ms), false, cancelled)?;
        if done.status.active() {
            return Err(ReplayFailure::System(anyhow::anyhow!(
                "Certification wait ended. Inspect job {job} before retrying."
            )));
        }
        if !done.checked() {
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
            return Err(if done.needs_proof_work() {
                ReplayFailure::Proof {
                    message,
                    diagnostics: errors.clone(),
                }
            } else {
                ReplayFailure::System(anyhow::Error::msg(message))
            });
        }

        let shared = self;
        let env = shared.fingerprint(cancelled)?;
        (!cancelled()).then_some(()).context("Call cancelled")?;
        let check = done.take_result()?;
        let verified = check.validated(proof, &env, lean::Mode::Certify)?;
        let state = shared.lock();
        (!state.stopping)
            .then_some(())
            .context("Workspace closing")?;
        proof.accepted_evidence(&state.db, &verified.identity)?;
        Ok(verified.identity.clone())
    }
}

impl Workspace {
    /// The caller owns a disposable snapshot. No publication or UI operation.
    pub(crate) fn replay(
        &self,
        graph: &Graph,
        proof: &Record,
        chain: &[&Record],
        deadline: &crate::process::Deadline<'_>,
    ) -> Result<lean::ProofIdentity, ReplayFailure> {
        let expired = || std::time::Instant::now() >= deadline.end;
        if expired() {
            return Err(ReplayFailure::System(anyhow::anyhow!(
                "Independent verification deadline exceeded"
            )));
        }
        // Replay the immutable snapshot. Interactive checks can refresh a tactic-only
        // edit, but a verifier must never certify a revision absent from its input.
        let saved = graph
            .current(&proof.id)
            .with_context(|| {
                format!(
                    "{} revision {} is stale. Recheck the proof in the workspace and export again.",
                    proof.id, proof.revision
                )
            })
            .map_err(ReplayFailure::Input)?;
        let env = lean::fingerprint_for(&self.shared.project, &expired)?;
        let job = {
            let state = self.shared.lock();
            let db = &state.db;
            let tx = db.transaction().context("Starting replay transaction")?;
            if let Some(link) = saved.objective_target() {
                db.require_opening(&saved.root, link.version)?;
            }
            let spec = graph
                .plan_with_references(
                    db,
                    saved,
                    Some(deadline.remaining_ms()?),
                    lean::Mode::Certify,
                    chain,
                )
                .map_err(ReplayFailure::Input)?;
            let (id, _) = self.enqueue(&state, saved, &env, "verify", &spec)?;
            tx.commit().map_err(anyhow::Error::from)?;
            id
        };
        self.shared.ready.notify_all();
        self.shared
            .await_certificate(saved, &job, deadline.remaining_ms()?, &expired)
    }
}

#[test]
fn replay_isolates_unaccepted_claims_but_stops_on_missing_history() -> Result<()> {
    use crate::process::{Deadline, Phase};
    use std::{
        sync::atomic::AtomicBool,
        time::{Duration, Instant},
    };

    let dir = tempfile::tempdir()?;
    let ws = Workspace::open(dir.path(), true)?;
    let opened = ws.handle(json!({"op":"open","objective":"A question in prose"}))?;
    let root = opened["root"].as_str().unwrap();
    for (revision, formal) in [(1, "False"), (2, "True")] {
        ws.handle(json!({"op":"write","id":root,"revision":revision,"formal":formal}))?;
    }
    ws.handle(json!({"op":"write","proves":{"id":root,"revision":3},"lean":"trivial"}))?;
    let graph = Graph::new(ws.shared.lock().db.heads(root)?);
    let proof = graph.current("@1")?;
    let deadline = Deadline {
        phase: Phase::Publication(&|| false),
        cancel: &AtomicBool::new(false),
        end: Instant::now() + Duration::from_secs(30),
    };
    assert!(matches!(
        ws.replay(&graph, proof, &[], &deadline),
        Err(ReplayFailure::Input(error)) if error.to_string().contains("pin:true")
    ));
    assert!(
        ws.handle(json!({"op":"jobs"}))?["jobs"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // A second in-memory store has no copy of the opening revision.
    let empty = Workspace::open(dir.path(), true)?;
    assert!(matches!(
        empty.replay(&graph, proof, &[], &deadline),
        Err(ReplayFailure::System(_))
    ));
    Ok(())
}
