//! One projection of a saved revision and the evidence that may speak for it.
use super::{Graph, Kind, Record, Verdict};
use crate::lean::ProofIdentity;
use crate::store::{Job, Phase, Store};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// A receipt belongs only to the named subject. Related proofs contribute
/// verdicts without borrowing that receipt or displacing the selected row.
enum Load {
    Record(Option<Value>),
    Snapshot { preview: bool },
    Context { preview: bool },
    Summary { preview: bool },
    Verdict,
}

#[derive(Clone, Copy)]
enum Objective {
    Different,
    NeedsReview,
    Accepted,
}

#[derive(Clone, Copy)]
pub(crate) struct Live<'a> {
    pub epoch: &'a str,
    pub environment: &'a dyn Fn() -> &'a str,
}

impl Graph {
    /// A proof body contains tactics, not its declaration. Derive that from
    /// the live claim pins, even for drafts. Never splice a shortened premise
    /// into a type, nor load its full attachment just to build a preview.
    fn signature(&self, proof: &Record) -> Result<Option<String>> {
        const LIMIT: usize = 2048;
        let mut size = proof.name.len();
        for link in proof.links.iter().filter(|l| l.is_claim()) {
            let formal = &self.current_input(link)?.formal;
            size += formal.len();
            if formal == "…" || formal.is_empty() || size > LIMIT {
                return Ok(None);
            }
        }
        let signature =
            crate::lean::theorem_signature(&proof.lean_name(), &self.proposition(proof)?);
        Ok((signature.len() <= LIMIT).then_some(signature))
    }

    pub(crate) fn snapshot_rows(
        &self,
        db: &Store,
        session: Option<Live<'_>>,
        previews: &HashSet<String>,
    ) -> Result<Vec<Value>> {
        self.project(
            db,
            session,
            self.records.iter().map(|r| {
                (
                    r,
                    Load::Snapshot {
                        preview: previews.contains(&r.id),
                    },
                )
            }),
        )
    }

    pub(crate) fn focus_row(
        &self,
        db: &Store,
        session: Option<(&str, &str)>,
        id: &str,
    ) -> Result<Value> {
        self.subject_row(db, session, self.get(id)?, None)
    }

    pub(crate) fn subject_row(
        &self,
        db: &Store,
        session: Option<(&str, &str)>,
        subject: &Record,
        receipt: Option<Value>,
    ) -> Result<Value> {
        if let Some(receipt) = &receipt {
            let job = Job::read(receipt)?;
            ensure!(
                !job.scratch
                    && job.root == subject.root
                    && job.subject == subject.id
                    && job.revision == subject.revision
                    && job.version == subject.version,
                "Receipt does not belong to this submission"
            );
        }
        let proofs = self
            .records
            .iter()
            .filter(|r| {
                subject.is_goal()
                    && r.kind == Kind::Proof
                    && r.target().is_some_and(|l| l.id == subject.id)
                    && !self.stale.contains(&r.id)
            })
            .map(|r| (r, Load::Verdict));
        let selected = std::iter::once((subject, Load::Record(receipt)));
        let resolve = || session.map_or("", |(_, env)| env);
        let live = session.map(|(epoch, _)| Live {
            epoch,
            environment: &resolve,
        });
        self.project(db, live, selected.chain(proofs))?
            .pop()
            .context("Missing record")
    }

    pub(crate) fn view(
        &self,
        db: &Store,
        session: Option<Live<'_>>,
        previews: Option<&HashSet<String>>,
        focus: Option<&str>,
    ) -> Result<Vec<Value>> {
        self.project(
            db,
            session,
            self.records.iter().map(|r| {
                let load = match (previews, focus) {
                    (Some(p), None) => Load::Summary {
                        preview: p.contains(&r.id),
                    },
                    (Some(p), Some(id)) if id != r.id => Load::Context {
                        preview: p.contains(&r.id),
                    },
                    _ => Load::Record(None),
                };
                (r, load)
            }),
        )
    }

    fn project<'a>(
        &self,
        db: &Store,
        session: Option<Live<'_>>,
        selected: impl IntoIterator<Item = (&'a Record, Load)>,
    ) -> Result<Vec<Value>> {
        let mut rows = Vec::new();
        // Approval belongs to the objective. Read its history at most once
        // per projection, even if many agents have proposed proofs.
        let mut objective = None;
        let mut solved: HashMap<&str, Vec<(&str, Verdict, bool)>> = HashMap::new();
        for (r, mut load) in selected {
            let mut v = if matches!(load, Load::Verdict) {
                json!({})
            } else {
                r.unchecked()?
            };
            if matches!(
                load,
                Load::Summary { preview: true }
                    | Load::Context { preview: true }
                    | Load::Snapshot { preview: true }
            ) {
                v["preview"] = json!(true);
            }
            if let Some(result) = &r.legacy_result {
                v["result"] = result.clone();
                v["status"] = result["status"].clone();
            }
            if r.kind == Kind::Problem {
                v["pinned"] = json!(db.sealed(r)?);
                if matches!(load, Load::Record(_) | Load::Context { .. }) {
                    r.suggest_finish(db, &mut v, &mut objective)?;
                } else if !db.matches_opening(&r.root, r.version)? {
                    v["revised"] = json!(true);
                }
            }
            if self.stale.contains(&r.id) {
                v["stale"] = json!(true);
                v["status"] = json!("stale");
                v["changedInputs"] = json!(
                    r.live_inputs()
                        .filter(|l| self.stale.contains(&l.id)
                            || !self.get(&l.id).is_ok_and(|n| n.version == l.version))
                        .map(|link| r.scoped(link))
                        .collect::<Vec<_>>()
                );
                if matches!(load, Load::Record(_) | Load::Context { .. })
                    && r.objective_target().is_some()
                    && self.refresh_order(db, r, None).is_ok()
                {
                    r.suggest_finish(db, &mut v, &mut objective)?;
                }
                rows.push(v);
                continue;
            }
            if r.kind == Kind::Proof && !matches!(load, Load::Snapshot { .. } | Load::Verdict) {
                if let Some(signature) = self.signature(r)? {
                    v["signature"] = signature.into();
                } else {
                    v["signatureTruncated"] = json!(true);
                }
            }
            if r.is_lean() || r.kind == Kind::Program {
                let job = match &mut load {
                    Load::Record(Some(exact)) => Some(exact.take()),
                    _ => db.latest(r)?,
                };
                if let Some(job) = job {
                    let current = session
                        .filter(|s| r.is_lean() && job["epoch"] == s.epoch)
                        .map(|s| (s.epoch, (s.environment)()));
                    r.apply_job(db, current, &load, &mut v, job)?;
                }
            }
            if r.kind == Kind::Proof && v["check"]["status"] == "checked" {
                let (link, verdict) = r.verdict(&mut v["check"]["verification"])?;
                if verdict != Verdict::Conditional {
                    solved.entry(&link.id).or_default().push((
                        &r.id,
                        verdict,
                        v["certified"] == true,
                    ));
                }
                v["status"] = json!(verdict);
            }
            if !matches!(load, Load::Verdict) {
                if r.kind == Kind::Proof && matches!(load, Load::Record(_) | Load::Context { .. }) {
                    r.suggest_finish(db, &mut v, &mut objective)?;
                }
                rows.push(v)
            }
        }
        for v in &mut rows {
            let id = v["id"].as_str().context("Missing record ID")?;
            let Some(proofs) = solved.get(id) else {
                continue;
            };
            let verdict = proofs[0].1;
            if proofs.iter().any(|(_, other, _)| *other != verdict) {
                v["status"] = json!("conflict");
                continue;
            }
            // Development checks settle local statements. Only a current
            // certificate for the original question can settle an investigation.
            let root = v["root"] == id;
            let ids: Vec<_> = proofs
                .iter()
                .filter_map(|&(id, _, certified)| (!root || certified).then_some(id))
                .collect();
            if !ids.is_empty() && v["revised"] != true {
                v["status"] = json!(verdict);
                v["proofs"] = json!(ids);
            }
        }
        Ok(rows)
    }
}
impl Record {
    /// A saved draft can go straight to certification. Never suggest it for a
    /// helper, an implication, or a different formal question.
    pub(crate) fn offer_finish(&self, db: &Store, row: &mut Value) -> Result<()> {
        self.suggest_finish(db, row, &mut None)
    }

    fn suggest_finish(
        &self,
        db: &Store,
        row: &mut Value,
        cached: &mut Option<(i64, Objective)>,
    ) -> Result<()> {
        let version = if self.kind == Kind::Problem {
            self.version
        } else if let Some(target) = self.objective_target()
            && matches!(
                row["status"].as_str(),
                Some("unchecked" | "replayed" | "refuted" | "stale")
            )
            && row["certified"] != true
        {
            target.version
        } else {
            return Ok(());
        };
        let decision = match *cached {
            Some((v, decision)) if v == version => decision,
            _ => {
                let decision = if !db.matches_opening(&self.root, version)? {
                    Objective::Different
                } else if (self.kind == Kind::Proof || !self.formal.is_empty())
                    && db.accepted_objective(&self.root, version)?.is_none()
                {
                    Objective::NeedsReview
                } else {
                    Objective::Accepted
                };
                *cached = Some((version, decision));
                decision
            }
        };
        match decision {
            Objective::Different if self.kind == Kind::Problem => row["revised"] = json!(true),
            Objective::NeedsReview => {
                row["completion"] = json!(
                    "Review the changed Lean target against the opening question. Only if it is faithful, check the root at its current revision with pin:true before finishing."
                );
            }
            Objective::Accepted if self.kind == Kind::Proof => {
                let mut request =
                    json!({"op":"finalize","root":self.root,"id":self.id,"revision":self.revision});
                if !db.persistent() {
                    request["op"] = json!("check");
                    request["certify"] = json!(true);
                } else {
                    row["completion"] = json!(crate::protocol::COMPLETION);
                }
                row["finishRequest"] = request;
            }
            _ => {}
        }
        Ok(())
    }

    fn apply_job(
        &self,
        db: &Store,
        session: Option<(&str, &str)>,
        load: &Load,
        v: &mut Value,
        mut j: Value,
    ) -> Result<()> {
        let program = self.kind == Kind::Program;
        if !program
            && session.is_none_or(|(epoch, env)| {
                env.is_empty() || j["epoch"] != epoch || j["environment"] != env
            })
        {
            v["previouslyChecked"] = json!(j["outcome"] == "checked");
            // A saved project can explain a past proof without granting
            // it a live verdict in a different compiler environment.
            if matches!(load, Load::Snapshot { .. })
                && self.kind == Kind::Proof
                && v["previouslyChecked"] == true
                && let Ok(Some(job)) = db.latest_result(self)
                && let Some(trace) = job["result"].get("proofTrace")
                && let Some(env) = job["environment"].as_str()
                && ProofIdentity::checked(self, &job["result"], env).is_ok()
            {
                v["proofTrace"] = trace.clone();
                v["proofTrace"]["historical"] = json!(true);
            }
            return Ok(());
        }
        let output = j.as_object_mut().and_then(|fields| fields.remove("result"));
        v["job"] = j;
        let j = &v["job"];
        let status = Job::read(j)?.status;
        if status.active() {
            v["status"] = if status == Phase::Queued {
                json!("pending")
            } else {
                json!(status)
            };
            return Ok(());
        }
        // Unfocused browser rows only need program outcome. Retrieve the
        // full payload for read/search and whenever evaluating Lean evidence.
        if !matches!(load, Load::Record(_)) && program && j["outcome"].is_string() {
            let outcome = j["outcome"].clone();
            v["status"] = outcome.clone();
            v["result"] = json!({"status":outcome});
            v["preview"] = json!(true);
            return Ok(());
        }
        let mut result = match output {
            Some(result) => result,
            None => db.job(j["id"].as_str().context("Missing job ID")?, false)?["result"].take(),
        };
        if self.is_goal() {
            // A valid proposition can still be false.
            v["validation"] = result["status"].clone();
        } else {
            v["status"] = result["status"].clone();
        }
        if program {
            v["result"] = result;
            return Ok(());
        }
        if self.kind == Kind::Proof && result["status"] == "checked" {
            let (epoch, env) = session.context("Missing verifier session")?;
            let identity = ProofIdentity::checked(self, &result, env)?;
            let fresh = result["verification"]["freshReplay"] == true;
            ensure!(
                fresh == (v["job"]["mode"] == "certify"),
                "Verification mode mismatch"
            );
            if self.objective_target().is_some()
                || !matches!(load, Load::Summary { .. } | Load::Verdict)
            {
                if !fresh
                    && let Some(mut cert) = self.verified_certificate(db, epoch, env)?
                    && identity == ProofIdentity::deserialize(&cert["result"]["verification"])?
                {
                    result["verification"] = cert["result"]["verification"].take();
                    if matches!(load, Load::Snapshot { .. })
                        && let Some(trace) = cert["result"].get_mut("proofTrace")
                    {
                        result["proofTrace"] = trace.take();
                    }
                    result["certificateJob"] = cert["id"].take();
                }
                v["certified"] = json!(result["verification"]["freshReplay"] == true);
                if v["certified"] == true
                    && let Some(link) = self.objective_target()
                {
                    db.require_accepted_objective(&self.root, link.version)?;
                    db.verify_objective(
                        &self.root,
                        link.version,
                        result["verification"]["objectiveHash"]
                            .as_str()
                            .context("Missing certified objective")?,
                    )?;
                }
                if matches!(load, Load::Snapshot { .. })
                    && let Some(trace) = result.get_mut("proofTrace")
                {
                    v["proofTrace"] = trace.take();
                }
            }
        }
        if !matches!(load, Load::Record(_))
            && let Some(fields) = result.as_object_mut()
        {
            // Summaries still validate the payload before conferring status.
            // Keep only the diagnostics needed by search and context.
            fields.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "status" | "error" | "errors" | "goals" | "gaps"
                ) || match load {
                    Load::Summary { .. } => matches!(key.as_str(), "exports" | "warnings" | "info"),
                    Load::Context { .. } => matches!(key.as_str(), "verification" | "delta"),
                    Load::Snapshot { .. } | Load::Verdict => false,
                    Load::Record(_) => unreachable!(),
                }
            });
            v["preview"] = json!(true);
        }
        v["check"] = result;
        Ok(())
    }
}

impl<'a> ProofIdentity<'a> {
    fn checked(proof: &Record, check: &'a Value, env: &str) -> Result<Self> {
        let receipt = &check["verification"];
        let identity = Self::deserialize(receipt).context("Missing theorem identity")?;
        let source = check["source"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .context("Missing proof source")?;
        ensure!(
            proof.kind == Kind::Proof
                && check["status"] == "checked"
                && receipt["kernelReplay"] == true
                && identity.environment == env
                && identity.theorem == proof.lean_name()
                && !identity.target_hash.is_empty()
                && identity.source_hash == crate::digest(source)
                && identity.objective_hash.is_some() == proof.objective_target().is_some(),
            "Verification mismatch. Certify again."
        );
        Ok(identity)
    }
}

impl Record {
    /// Publication and inheritance of a stronger certificate share a single
    /// check, including the theorem name, kernel replay and exact source.
    pub(crate) fn verified_certificate(
        &self,
        db: &Store,
        epoch: &str,
        env: &str,
    ) -> Result<Option<Value>> {
        let Some(cert) = db.certificate(self, epoch, env)? else {
            return Ok(None);
        };
        ProofIdentity::checked(self, &cert["result"], env)?;
        ensure!(
            cert["result"]["verification"]["freshReplay"] == true,
            "Missing fresh replay"
        );
        Ok(Some(cert))
    }
}

#[test]
fn theorem_identity_is_independent_of_diagnostic_metadata() -> Result<()> {
    let proof = Record {
        kind: Kind::Proof,
        name: "exampleProof".into(),
        ..Default::default()
    };
    let source = "theorem exampleProof : True := by trivial";
    let checked = json!({"source":source,"status":"checked","verification":{
        "kernelReplay":true, "environment":"e", "theorem":"exampleProof",
        "targetHash":"goal", "sourceHash":crate::digest(source)
    }});
    let key = ProofIdentity::checked(&proof, &checked, "e")?;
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
        assert!(
            !ProofIdentity::checked(&proof, &changed, "e").is_ok_and(|v| v == key),
            "{field}"
        );
    }
    let mut same = checked.clone();
    same["elapsedMs"] = json!(97);
    assert!(ProofIdentity::checked(&proof, &same, "e")? == key);
    Ok(())
}
