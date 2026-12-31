//! Proof evidence is checked before it can resolve a goal or leave the workspace.
use crate::{Kind, Link, Record, lean::ProofIdentity, model::Verdict, store::Store};
use crate::{
    lean::Mode,
    store::{Job, Outcome},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy)]
pub(crate) struct Conclusion<'a> {
    pub id: &'a str,
    original: bool,
    pub target: &'a Link,
    pub verdict: Verdict,
    pub certified: bool,
}

/// The worker may add diagnostic fields. Only the typed fields confer evidence.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Verification {
    #[serde(flatten)]
    pub identity: ProofIdentity,
    kernel_replay: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<Mode>,
    #[serde(default)]
    pub fresh_replay: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toolchain: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objective_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objective_revision: Option<i64>,
    #[serde(flatten)]
    pub claim: Option<Claim>,
    #[serde(flatten)]
    details: std::collections::BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkerResult {
    pub status: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification: Option<Verification>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objective_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    challenge: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof_trace: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    certificate_job: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reused: Option<Value>,
    #[serde(flatten)]
    pub diagnostics: std::collections::BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Claim {
    root: bool,
    target: String,
    direction: String,
}

impl Conclusion<'_> {
    pub fn claim(&self) -> Claim {
        Claim {
            root: self.original,
            target: self.target.id.clone(),
            direction: self.target.rel.clone(),
        }
    }
}

#[derive(Default)]
pub(crate) struct Conclusions<'a>(std::collections::HashMap<&'a str, Vec<Conclusion<'a>>>);

pub(crate) enum Resolution<'a> {
    Open,
    Conflict,
    Resolved(Conclusion<'a>, Vec<&'a str>),
}

impl<'a> Conclusions<'a> {
    pub fn add(&mut self, outcome: Conclusion<'a>) {
        if outcome.verdict != Verdict::Conditional {
            self.0.entry(&outcome.target.id).or_default().push(outcome);
        }
    }
    pub fn resolve(&self, goal: &Record, revised: bool) -> Resolution<'a> {
        let Some(proofs) = self.0.get(goal.id.as_str()) else {
            return Resolution::Open;
        };
        let verdict = proofs[0].verdict;
        if proofs.iter().any(|p| p.verdict != verdict) {
            return Resolution::Conflict;
        }
        let mut eligible = proofs
            .iter()
            .filter(|p| goal.kind() != Kind::Problem || p.certified);
        let Some(primary) = eligible.next().filter(|_| !revised) else {
            return Resolution::Open;
        };
        let ids = std::iter::once(primary.id)
            .chain(eligible.map(|p| p.id))
            .collect();
        Resolution::Resolved(*primary, ids)
    }
}

impl Record {
    // Both the browser and the publisher label a checked theorem from its
    // direction and premises. Only the latter decides which job can publish.
    pub(crate) fn conclusion(&self, certified: bool) -> Result<Conclusion<'_>> {
        let link = self.target().context("Proof without target")?;
        let conditional = self.refs("requires").next().is_some();
        let status = if conditional {
            Verdict::Conditional
        } else if link.rel == "refutes" {
            Verdict::Refuted
        } else {
            Verdict::Replayed
        };
        Ok(Conclusion {
            id: &self.id,
            original: self.objective_target().is_some(),
            target: link,
            verdict: status,
            certified,
        })
    }

    pub(crate) fn accepted_evidence(
        &self,
        db: &Store,
        identity: &ProofIdentity,
    ) -> Result<Option<(&'static str, i64)>> {
        let Some(link) = self.objective_target() else {
            return Ok(None);
        };
        let accepted = db.require_accepted_objective(&self.root, link.version)?;
        db.verify_objective(
            &self.root,
            link.version,
            identity
                .objective_hash
                .as_deref()
                .context("Missing certified objective")?,
        )?;
        Ok(Some(accepted))
    }

    // Check a competing conclusion without rendering a document or projecting
    // unrelated evidence. Pending work and earlier sessions carry no verdict.
    pub(crate) fn live_proof(
        &self,
        db: &Store,
        epoch: &str,
        env: &str,
    ) -> Result<Option<Conclusion<'_>>> {
        let Some(mut raw) = db.latest_result(self)? else {
            return Ok(None);
        };
        let job = &raw;
        if !job.current(epoch, env) || !job.checked() {
            return Ok(None);
        }
        let mode = job.mode.context("Missing Lean mode")?;
        let mut check = raw.take_result()?;
        self.evaluate(
            db,
            epoch,
            env,
            mode,
            &mut check,
            self.objective_target().is_some(),
        )
        .map(Some)
    }

    // A later development check may inherit only an identical certificate.
    pub(crate) fn evaluate<'a>(
        &'a self,
        db: &Store,
        epoch: &str,
        env: &str,
        mode: Mode,
        check: &mut WorkerResult,
        inherit: bool,
    ) -> Result<Conclusion<'a>> {
        let receipt = check.validated(self, env, mode)?;
        if !receipt.fresh_replay
            && inherit
            && let Some(cert) = self.verified_certificate(db, epoch, env)?
            && receipt.identity == cert.verification.identity
        {
            check.verification = Some(cert.verification);
            if cert.trace.is_some() {
                check.proof_trace = cert.trace;
            }
            check.certificate_job = Some(cert.id);
        }
        let verification = check
            .verification
            .as_ref()
            .context("Missing verification")?;
        if verification.fresh_replay {
            self.accepted_evidence(db, &verification.identity)?;
        }
        self.conclusion(verification.fresh_replay)
    }
}

impl WorkerResult {
    pub fn terminal(status: Outcome, error: Option<String>) -> Self {
        Self {
            status,
            error,
            objective_hash: None,
            verification: None,
            elapsed_ms: None,
            source: None,
            challenge: None,
            proof_trace: None,
            reused: None,
            certificate_job: None,
            diagnostics: Default::default(),
        }
    }

    pub fn identity(&self) -> Result<Option<&str>> {
        let outer = self.objective_hash.as_deref();
        let nested = self
            .verification
            .as_ref()
            .and_then(|v| v.identity.objective_hash.as_deref());
        ensure!(
            outer == nested || outer.is_none() || nested.is_none(),
            "Conflicting objective hashes"
        );
        Ok(outer.or(nested))
    }

    pub fn into_wire(self) -> Value {
        serde_json::json!(self)
    }

    pub fn validated(&self, proof: &Record, env: &str, mode: Mode) -> Result<&Verification> {
        let receipt = self
            .verification
            .as_ref()
            .context("Missing theorem identity")?;
        let identity = &receipt.identity;
        ensure!(
            receipt.fresh_replay == (mode == Mode::Certify)
                && receipt.mode.is_none_or(|m| m == mode),
            "Verification mode mismatch"
        );
        self.identity()?;
        ensure!(
            self.challenge
                .as_ref()
                .is_none_or(|s| crate::digest(s) == identity.target_hash),
            "Challenge hash mismatch"
        );
        let source = self
            .source
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .context("Missing proof source")?;
        ensure!(
            proof.kind() == Kind::Proof
                && self.status == Outcome::Checked
                && receipt.kernel_replay
                && identity.environment == env
                && identity.theorem == proof.lean_name()
                && !identity.target_hash.is_empty()
                && identity.source_hash == crate::digest(source)
                && identity.objective_hash.is_some() == proof.objective_target().is_some(),
            "Verification mismatch. Certify again."
        );
        Ok(receipt)
    }
}

impl Job {
    pub(crate) fn evidence<'a>(
        &self,
        db: &Store,
        result: &'a WorkerResult,
    ) -> Result<Option<(i64, &'a str)>> {
        if self.scratch || !matches!(result.status, Outcome::Checked | Outcome::Valid) {
            return Ok(None);
        }
        let record = db.record(&self.root, &self.subject, self.revision)?;
        ensure!(
            record.version == self.version
                && record.is_lean()
                && record.is_goal() == (result.status == Outcome::Valid),
            "Lean subject mismatch for {}",
            self.id
        );
        let hash = result.identity()?;
        let input = crate::lean::Submission::deserialize(&self.request)?;
        let expected = record.objective_version(input.pin);
        ensure!(
            self.target.as_ref().map(|p| &p.link) == record.target()
                && self
                    .requires
                    .iter()
                    .map(|p| &p.link)
                    .eq(record.refs("requires")),
            "Submission pins differ from {} revision {}",
            record.id,
            record.revision
        );
        ensure!(
            self.objective_version == expected,
            "Objective version mismatch for {}",
            self.id
        );
        let mode = self.mode.context("Missing Lean mode")?;
        record.validate_submission(db, &input, mode)?;
        ensure!(
            (!input.pin || record.kind() == Kind::Problem)
                && (mode != Mode::Certify || record.kind() == Kind::Proof)
                && input.palomar == result.challenge.is_some(),
            "Invalid Lean submission options"
        );
        if record.kind() == Kind::Proof {
            let env = self
                .environment
                .as_deref()
                .filter(|s| !s.is_empty())
                .context("Missing Lean environment")?;
            result.validated(&record, env, mode)?;
        } else {
            ensure!(result.verification.is_none(), "Unexpected theorem receipt");
        }
        match (expected, hash) {
            (Some(version), Some(hash)) => Ok(Some((version, hash))),
            (None, None) => Ok(None),
            _ => anyhow::bail!("Missing or unexpected Lean objective identity"),
        }
    }
}

/// Decoded once at the job store boundary. Keep the full wire receipt
/// for clients, while decisions use the validated identity.
pub(crate) struct VerifiedProof {
    pub id: String,
    pub source: String,
    pub challenge: Option<String>,
    pub verification: Verification,
    pub trace: Option<Value>,
    pub inputs: Value,
}

impl Record {
    /// Publication and inheritance of a stronger certificate share a single
    /// check, including the theorem name, kernel replay and exact source.
    pub(crate) fn verified_certificate(
        &self,
        db: &Store,
        epoch: &str,
        env: &str,
    ) -> Result<Option<VerifiedProof>> {
        let Some(mut cert) = db.certificate(self, epoch, env)? else {
            return Ok(None);
        };
        if let Some((version, hash)) =
            cert.evidence(db, cert.result.as_deref().context("Missing certificate")?)?
        {
            db.verify_objective(&cert.root, version, hash)?;
        }
        let id = cert.id.clone();
        let check = cert.take_result()?;
        Ok(Some(VerifiedProof {
            id,
            source: check.source.context("Missing proof source")?,
            challenge: check.challenge,
            verification: check.verification.context("Missing verification")?,
            trace: check.proof_trace,
            inputs: check.reused.unwrap_or_default(),
        }))
    }
}

#[cfg(test)]
use serde_json::json;
#[test]
fn theorem_identity_is_independent_of_diagnostic_metadata() -> Result<()> {
    let proof = Record {
        body: crate::Body::Proof {
            name: "exampleProof".into(),
            explicit_lean: false,
        },
        ..Default::default()
    };
    let source = "theorem exampleProof : True := by trivial";
    let checked = json!({"source":source,"status":"checked","verification":{
        "kernelReplay":true, "environment":"e", "theorem":"exampleProof",
        "targetHash":"goal", "sourceHash":crate::digest(source)
    }});
    let identity = |raw: &Value| -> Result<ProofIdentity> {
        let check: WorkerResult = serde_json::from_value(raw.clone())?;
        check.validated(&proof, "e", Mode::Check)?;
        Ok(check.verification.unwrap().identity)
    };
    let key = identity(&checked)?;
    for (field, value) in [
        ("/source", json!("theorem other : True := by trivial")),
        ("/status", json!("repair")),
        ("/verification/kernelReplay", json!(false)),
        ("/verification/environment", json!("other")),
        ("/verification/theorem", json!("other")),
        ("/verification/sourceHash", json!("other")),
        ("/verification/targetHash", json!("other")),
    ] {
        let mut changed = checked.clone();
        *changed.pointer_mut(field).unwrap() = value;
        assert!(!identity(&changed).is_ok_and(|v| v == key), "{field}");
    }
    let mut same = checked.clone();
    same["elapsedMs"] = json!(97);
    assert!(identity(&same)? == key);
    Ok(())
}

#[test]
fn replay_flags_are_typed_and_extensions_survive_round_trip() -> Result<()> {
    let mut raw = json!({"status":"checked","diagnosticExtension":[1,2],"verification":{
        "kernelReplay":true,"freshReplay":true,"environment":"e","theorem":"proof",
        "sourceHash":"s","targetHash":"g","root":true,"target":"goal","direction":"proves",
        "future":{"detail":42}
    }});
    let check: WorkerResult = serde_json::from_value(raw.clone())?;
    assert!(check.verification.as_ref().unwrap().claim.is_some());
    assert_eq!(serde_json::to_value(check)?, raw);
    raw["verification"]["freshReplay"] = json!("true");
    assert!(serde_json::from_value::<WorkerResult>(raw).is_err());
    Ok(())
}
