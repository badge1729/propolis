//! Proof evidence is checked before it can resolve a goal or leave the workspace.
use crate::{Kind, Link, Record, lean::ProofIdentity, model::Verdict, store::Store};
use crate::{
    lean::Mode,
    store::{Job, Outcome},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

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
    details: BTreeMap<String, Value>,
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
    pub diagnostics: BTreeMap<String, Value>,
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
        let status = if self.has_premises() {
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
        live: crate::model::Live<'_>,
    ) -> Result<Option<Conclusion<'_>>> {
        let Some(job) = db.latest(self)?.filter(Job::checked) else {
            return Ok(None);
        };
        let Some((epoch, env)) = live.current(&job) else {
            return Ok(None);
        };
        let mode = job.mode.context("Missing Lean mode")?;
        let mut check = db.job(&job.id, false)?.take_result()?;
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
        if receipt.fresh_replay {
            self.accepted_evidence(db, &receipt.identity)?;
        } else if inherit
            && let Some(cert) = self.verified_certificate(db, epoch, env)?
            && receipt.identity == cert.verification.identity
        {
            check.verification = Some(cert.verification);
            if cert.trace.is_some() {
                check.proof_trace = cert.trace;
            }
            check.certificate_job = Some(cert.id);
        } else {
            return self.conclusion(false);
        }
        self.conclusion(true)
    }
}

// Proofs carry the audit inside verification. A pinned statement carries it
// directly on the result. Historical receipts may omit these details.
fn validate_audit(fields: &BTreeMap<String, Value>) -> Result<()> {
    if let Some(axioms) = fields.get("axioms") {
        crate::lean::checked_axioms(axioms)?;
    }
    if let Some(imports) = fields.get("importCheck") {
        crate::lean::check_imports(imports)?;
    }
    Ok(())
}

impl Verification {
    fn validate_replay(&self, mode: Mode) -> Result<()> {
        ensure!(
            self.kernel_replay
                && self.fresh_replay == (mode == Mode::Certify)
                && self.mode.is_none_or(|m| m == mode),
            "Verification mode mismatch or missing kernel replay"
        );
        validate_audit(&self.details)?;
        if let (Some(pin), Some(version)) = (&self.toolchain, self.details.get("leanVersion")) {
            crate::lean::check_version(pin, version.as_str().context("Invalid Lean version")?)?;
        }
        Ok(())
    }

    // A standalone receipt can establish internal consistency only. Binding
    // the formal statement to the original question still needs the workspace.
    pub(crate) fn validate_publication(&self, root: &str, status: Verdict) -> Result<()> {
        self.validate_replay(Mode::Certify)?;
        let claim = self.claim.as_ref().context("Missing certified claim")?;
        ensure!(
            claim.root
                && !root.is_empty()
                && claim.target == root
                && matches!(
                    (claim.direction.as_str(), status),
                    ("proves", Verdict::Replayed) | ("refutes", Verdict::Refuted)
                ),
            "Publication verdict and certified claim disagree"
        );
        let valid_hash = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
        let revision = self
            .objective_revision
            .context("Missing objective revision")?;
        ensure!(
            revision > 0
                && self.objective_status.as_deref().is_none_or(|s| match s {
                    "original" => revision == 1,
                    "firstFormalization" | "revised" => revision > 1,
                    _ => false,
                })
                && self
                    .identity
                    .objective_hash
                    .as_deref()
                    .is_some_and(valid_hash)
                && valid_hash(&self.identity.environment)
                && valid_hash(&self.identity.target_hash)
                && ["compilerSha256", "manifestSha256"].iter().all(|key| self
                    .details
                    .get(*key)
                    .is_none_or(|v| v.as_str().is_some_and(valid_hash)))
                && crate::lean::identifier(&self.identity.theorem),
            "Incomplete publication identity"
        );
        Ok(())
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

    // Check the raw attempt before a read can inherit a stronger certificate.
    // Optional diagnostics cannot contradict the successful verdict.
    fn validate_success(&self, mode: Mode, environment: Option<&str>) -> Result<()> {
        ensure!(
            self.error.is_none(),
            "Successful Lean result reports an error"
        );
        for (field, value) in &self.diagnostics {
            let consistent = match field.as_str() {
                "kernelReplay" => value.as_bool() == Some(true),
                "errors" | "gaps" | "goals" => value.as_array().is_some_and(Vec::is_empty),
                "statementOnly" => value.as_bool() == Some(self.status == Outcome::Valid),
                "mode" => Mode::deserialize(value)? == mode,
                "environment" => value.as_str().is_some_and(|env| Some(env) == environment),
                "leanVersion" | "axioms" | "importCheck" => self
                    .verification
                    .as_ref()
                    .and_then(|receipt| receipt.details.get(field))
                    .is_none_or(|reported| reported == value),
                _ => continue,
            };
            ensure!(consistent, "Inconsistent {field} in successful Lean result");
        }
        validate_audit(&self.diagnostics)
    }

    pub fn validated(&self, proof: &Record, env: &str, mode: Mode) -> Result<&Verification> {
        self.validate_success(mode, Some(env))?;
        let receipt = self
            .verification
            .as_ref()
            .context("Missing theorem identity")?;
        let identity = &receipt.identity;
        receipt.validate_replay(mode)?;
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
        if result.status == Outcome::Finished {
            let record = (!self.scratch)
                .then(|| db.record(&self.root, &self.subject, self.revision))
                .transpose()?;
            let inputs = crate::experiment::validate_run(&self.request, result, record.as_ref())?;
            self.validate_program_inputs(db, record.as_ref(), inputs)?;
            return Ok(None);
        }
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
            result.validate_success(mode, self.environment.as_deref())?;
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
    pub accepted: Option<(&'static str, i64)>,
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
        let check = cert.take_result()?;
        cert.evidence(db, &check)?;
        let verification = check.verification.context("Missing verification")?;
        Ok(Some(VerifiedProof {
            id: cert.attempt.id,
            accepted: self.accepted_evidence(db, &verification.identity)?,
            source: check.source.context("Missing proof source")?,
            challenge: check.challenge,
            verification,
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
