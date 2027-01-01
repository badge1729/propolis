//! One projection of a saved revision and the evidence that may speak for it.
use super::{Graph, Kind, Record, Verdict};
use crate::evidence::WorkerResult;
use crate::evidence::{Conclusions, Resolution};
use crate::protocol::{Op, Query};
use crate::store::{Job, Outcome, Phase, Store};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum State {
    Open,
    Unchecked,
    #[default]
    Saved,
    Stale,
    Active(Phase),
    Completed(Outcome),
    Verdict(Verdict),
    Conflict,
}

impl State {
    pub fn initial(kind: Kind) -> Self {
        match kind {
            Kind::Statement | Kind::Problem => Self::Open,
            Kind::Definition | Kind::Proof => Self::Unchecked,
            _ => Self::Saved,
        }
    }

    // One value controls both the state visible to the reader and which
    // actions can be suggested. A status label is never an evidence input.
    pub fn name(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Unchecked => "unchecked",
            Self::Saved => "saved",
            Self::Stale => "stale",
            Self::Active(Phase::Queued) => "pending",
            Self::Active(phase) => phase.name(),
            Self::Completed(outcome) => outcome.name(),
            Self::Verdict(verdict) => verdict.name(),
            Self::Conflict => "conflict",
        }
    }

    pub fn resolved(self) -> bool {
        matches!(self, Self::Verdict(Verdict::Replayed | Verdict::Refuted))
    }

    pub fn complete(self) -> bool {
        self.resolved()
            || matches!(
                self,
                Self::Saved | Self::Completed(Outcome::Checked | Outcome::Finished)
            )
    }
}

/// A view owns the original record and only the facts derived for this read.
/// The stored revision is the sole authority for identity, inputs and text.
pub(crate) struct ViewRecord {
    pub record: Record,
    pub facts: Facts,
}

#[derive(Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(serde::Deserialize), serde(default))]
pub(crate) struct Facts {
    #[serde(skip)]
    pub state: State,
    #[serde(skip)]
    pub finish: Option<Finish>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub proofs: Vec<String>,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub job: Option<Box<Job>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previously_checked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub certified: Option<bool>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub revised: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub preview: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub signature_truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Box<WorkerResult>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<Value>,
    #[serde(rename = "proofTrace", skip_serializing_if = "Option::is_none")]
    pub trace: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validation: Option<Outcome>,
    #[serde(rename = "changedInputs", skip_serializing_if = "Vec::is_empty")]
    changed: Vec<crate::store::JobLink>,
}

/// All that can be missing from a preview. No IDs, links or verdicts.
pub(crate) struct Detail {
    pub content: String,
    pub body: super::Body,
    pub result: Option<Box<WorkerResult>>,
    pub signature: Option<String>,
}

enum Load {
    Record(Option<Box<Job>>),
    Review,
    Snapshot { traces: bool },
    Context,
    Summary,
}

impl ViewRecord {
    pub fn kind(&self) -> Kind {
        self.record.kind()
    }

    pub fn id(&self) -> &str {
        &self.record.id
    }

    pub fn expand(&mut self, full: Detail) -> Result<()> {
        ensure!(
            full.body.kind() == self.kind(),
            "Expanded record kind mismatch"
        );
        self.record.content = full.content;
        if self.record.is_goal() {
            self.record.body = full.body;
        }
        if full.result.is_some() {
            self.facts.result = full.result;
        }
        if full.signature.is_some() {
            self.facts.signature = full.signature;
        }
        self.facts.preview = false;
        Ok(())
    }

    #[cfg(test)]
    pub fn render(&self) -> Result<Value> {
        self.facts.render(&self.record)
    }
}

impl Facts {
    pub(crate) fn new(kind: Kind) -> Self {
        Self {
            state: State::initial(kind),
            ..Default::default()
        }
    }

    fn resolve(&mut self, goal: &Record, solved: &Conclusions<'_>) {
        match solved.resolve(goal, self.revised) {
            Resolution::Open => {}
            Resolution::Conflict => self.state = State::Conflict,
            Resolution::Resolved(primary, proofs) => {
                self.state = State::Verdict(primary.verdict);
                self.proofs = proofs.into_iter().map(str::to_owned).collect();
            }
        }
    }

    pub fn render(&self, record: &Record) -> Result<Value> {
        let mut row = record.wire(Some(self))?;
        row["stale"] = (self.state == State::Stale).into();
        row["status"] = self.state.name().into();
        if let Some(finish) = self.finish {
            if let Some(message) = finish.message() {
                row["completion"] = message.into();
            }
            if let Some(request) = finish.request(record) {
                row["finishRequest"] = request;
            }
        }
        Ok(row)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Finish {
    Review,
    Finalize,
    Check,
}
impl Finish {
    pub fn message(self) -> Option<&'static str> {
        match self {
            Self::Review => Some(
                "Review the changed Lean target against the opening question. Only if it is faithful, check the root at its current revision with pin:true before finishing.",
            ),
            Self::Finalize => Some(crate::protocol::COMPLETION),
            Self::Check => None,
        }
    }
    pub fn request(self, record: &Record) -> Option<Value> {
        let op = match self {
            Finish::Review => return None,
            Finish::Finalize => "finalize",
            Finish::Check => "check",
        };
        let mut request =
            json!({"op":op,"root":record.root,"id":record.id,"revision":record.revision});
        if op == "check" {
            request["certify"] = true.into();
        }
        Some(request)
    }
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
    pub environment: &'a dyn Fn() -> Result<&'a str, &'a str>,
}

impl<'a> Live<'a> {
    // A saved program or another service's job never needs a project scan.
    pub fn current(self, job: &Job) -> Option<(&'a str, &'a str)> {
        if job.lane != crate::store::Lane::Lean || job.epoch.as_deref() != Some(self.epoch) {
            return None;
        }
        let env = (self.environment)().ok()?;
        (!env.is_empty() && job.environment.as_deref() == Some(env)).then_some((self.epoch, env))
    }
}

impl Graph {
    /// A proof body contains tactics, not its declaration. Derive that from
    /// the live claim pins, even for drafts. Never splice a shortened premise
    /// into a type, nor load its full attachment just to build a preview.
    fn signature(&self, proof: &Record) -> Result<Option<String>> {
        const LIMIT: usize = 2048;
        let mut size = proof.name().len();
        for link in proof.links.iter().filter(|l| l.is_claim()) {
            let formal = self.current_input(link)?.formal();
            size += formal.len();
            if formal == "…" || formal.is_empty() || size > LIMIT {
                return Ok(None);
            }
        }
        let signature =
            crate::lean::theorem_signature(&proof.lean_name(), &self.proposition(proof)?);
        Ok((signature.len() <= LIMIT).then_some(signature))
    }

    pub(crate) fn subject_row(
        &self,
        db: &Store,
        session: Option<Live<'_>>,
        subject: &Record,
        receipt: Option<Job>,
    ) -> Result<Facts> {
        if let Some(job) = &receipt {
            ensure!(
                !job.scratch
                    && job.root == subject.root
                    && job.subject == subject.id
                    && job.revision == subject.revision
                    && job.version == subject.version,
                "Receipt does not belong to this submission"
            );
        }
        let mut solved = Conclusions::default();
        if subject.is_goal()
            && let Some(live) = session
        {
            for r in &self.records {
                if r.kind() == Kind::Proof
                    && r.target().is_some_and(|l| l.id == subject.id)
                    && !self.stale.contains(&r.id)
                    && let Some(outcome) = r.live_proof(db, live)?
                {
                    solved.add(outcome);
                }
            }
        }
        let mut row = self.project(
            db,
            session,
            subject,
            Load::Record(receipt.map(Box::new)),
            &mut None,
            &mut solved,
        )?;
        // Only a single-record reply serializes changedInputs. Multi-record
        // views already describe changes on the original links.
        if row.state == State::Stale {
            row.changed = subject
                .live_inputs()
                .filter(|l| {
                    self.stale.contains(&l.id)
                        || !self.get(&l.id).is_ok_and(|n| n.version == l.version)
                })
                .map(|link| crate::store::JobLink {
                    root: subject.root.clone(),
                    link: link.clone(),
                })
                .collect();
        }
        row.resolve(subject, &solved);
        Ok(row)
    }

    pub(crate) fn view(
        self,
        db: &Store,
        session: Option<Live<'_>>,
        q: &Query,
    ) -> Result<Vec<ViewRecord>> {
        let mut rows = Vec::with_capacity(self.records.len());
        let mut objective = None;
        let mut solved = Conclusions::default();
        for r in &self.records {
            let load = match q.op {
                _ if q.review && r.kind() != Kind::Program => Load::Review,
                Op::Snapshot => Load::Snapshot { traces: !q.compact },
                Op::Context if q.id.as_deref().unwrap_or(&r.root) == r.id => Load::Record(None),
                Op::Context => Load::Context,
                _ => Load::Summary,
            };
            rows.push(self.project(db, session, r, load, &mut objective, &mut solved)?);
        }
        for (r, row) in self.records.iter().zip(&mut rows) {
            row.resolve(r, &solved);
        }
        Ok(self
            .records
            .into_iter()
            .zip(rows)
            .map(|(record, facts)| ViewRecord { record, facts })
            .collect())
    }

    fn project<'a>(
        &self,
        db: &Store,
        session: Option<Live<'_>>,
        r: &'a Record,
        mut load: Load,
        objective: &mut Option<(i64, Objective)>,
        solved: &mut Conclusions<'a>,
    ) -> Result<Facts> {
        let mut row = Facts::new(r.kind());
        // Independent review needs exact sources and finished program output.
        // It has no use for competing conclusions, Lean jobs or their receipts.
        if matches!(load, Load::Review) {
            if self.stale.contains(&r.id) {
                row.state = State::Stale;
            }
            return Ok(row);
        }
        let detailed = matches!(load, Load::Record(_) | Load::Context);
        if r.kind() == Kind::Problem {
            row.pinned = Some(db.sealed(r)?);
            if detailed {
                row.offer_finish(db, r, objective)?;
            } else {
                row.revised = !db.matches_opening(&r.root, r.version)?;
            }
        }
        if self.stale.contains(&r.id) {
            row.state = State::Stale;
            if detailed && r.objective_target().is_some() && self.refresh_order(db, r, None).is_ok()
            {
                row.offer_finish(db, r, objective)?;
            }
            return Ok(row);
        }
        if r.kind() == Kind::Proof && !matches!(load, Load::Snapshot { .. }) {
            row.signature = self.signature(r)?;
            row.signature_truncated = row.signature.is_none();
        }
        if r.is_lean() || r.kind() == Kind::Program {
            let job = match &mut load {
                Load::Record(slot) if slot.is_some() => slot.take().map(|job| *job),
                _ => db.latest(r)?,
            };
            if let Some(job) = job {
                row.apply_job(db, session, r, &load, job, solved)?;
            }
        }
        if detailed && r.kind() == Kind::Proof {
            row.offer_finish(db, r, objective)?;
        }
        Ok(row)
    }
}

impl Record {
    pub(crate) fn draft_reply(&self, db: &Store) -> Result<Value> {
        let mut row = Facts::new(self.kind());
        row.offer_finish(db, self, &mut None)?;
        row.render(self)
    }
}

impl Facts {
    fn offer_finish(
        &mut self,
        db: &Store,
        r: &Record,
        cached: &mut Option<(i64, Objective)>,
    ) -> Result<()> {
        let version = if r.kind() == Kind::Problem {
            r.version
        } else if let Some(target) = r.objective_target()
            && (self.job.is_none() || self.certified == Some(false))
        {
            target.version
        } else {
            return Ok(());
        };
        let decision = match *cached {
            Some((v, decision)) if v == version => decision,
            _ => {
                let decision = if !db.matches_opening(&r.root, version)? {
                    Objective::Different
                } else if (r.kind() == Kind::Proof || !r.formal().is_empty())
                    && db.accepted_objective(&r.root, version)?.is_none()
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
            Objective::Different if r.kind() == Kind::Problem => self.revised = true,
            Objective::NeedsReview => self.finish = Some(Finish::Review),
            Objective::Accepted if r.kind() == Kind::Proof => {
                self.finish = Some(if db.persistent() {
                    Finish::Finalize
                } else {
                    Finish::Check
                })
            }
            _ => {}
        }
        Ok(())
    }

    fn apply_job<'a>(
        &mut self,
        db: &Store,
        session: Option<Live<'_>>,
        r: &'a Record,
        load: &Load,
        mut job: Job,
        solved: &mut Conclusions<'a>,
    ) -> Result<()> {
        let current = session.and_then(|s| s.current(&job));
        let program = r.kind() == Kind::Program;
        if !program && current.is_none() {
            self.previously_checked = Some(job.checked());
            if matches!(load, Load::Snapshot { traces: true } | Load::Record(_))
                && r.kind() == Kind::Proof
                && job.checked()
                && let Ok(check) = job_output(db, &mut job)
                && let Some(env) = job.environment.as_deref()
                && let Some(mode) = job.mode
                && check.validated(r, env, mode).is_ok()
                && let Some(mut trace) = check.proof_trace
            {
                trace["historical"] = true.into();
                self.trace = Some(trace);
            }
            return Ok(());
        }
        let full = matches!(load, Load::Record(_));
        if job.status.active() {
            self.state = State::Active(job.status);
        } else if !full
            && program
            && let Some(outcome) = job.outcome
        {
            self.state = State::Completed(outcome);
            self.result = Some(Box::new(WorkerResult::terminal(outcome, None)));
            self.preview = true;
        } else {
            let mut result = job_output(db, &mut job)?;
            // Snapshots use typed verdicts and optional traces. They never
            // expose a diagnostic check or its nested claim.
            let snapshot = matches!(load, Load::Snapshot { .. });
            let mut claim = None;
            if r.kind() == Kind::Proof && result.status == Outcome::Checked {
                let (epoch, env) = current.context("Missing verifier session")?;
                let detail = r.objective_target().is_some() || !matches!(load, Load::Summary);
                let evidence = r.evaluate(
                    db,
                    epoch,
                    env,
                    job.mode.context("Missing Lean mode")?,
                    &mut result,
                    detail,
                )?;
                if detail {
                    self.certified = Some(evidence.certified);
                }
                if matches!(load, Load::Snapshot { traces: true }) {
                    self.trace = result.proof_trace.take();
                }
                self.state = State::Verdict(evidence.verdict);
                claim = (!snapshot).then(|| evidence.claim());
                solved.add(evidence);
            } else if r.is_goal() {
                self.validation = Some(result.status);
            } else {
                self.state = State::Completed(result.status);
            }
            if program {
                self.result = Some(Box::new(result));
            } else {
                self.preview = !full;
                if !snapshot {
                    self.check = Some(result.render(load, claim)?);
                }
            }
        }
        self.job = Some(Box::new(job));
        Ok(())
    }
}

// A just-completed job already carries its receipt. Older results must still
// belong to exactly the selected attempt, even if another job finished.
fn job_output(db: &Store, job: &mut Job) -> Result<WorkerResult> {
    match job.result.take() {
        Some(result) => Ok(*result),
        None => db.job(&job.id, false)?.take_result(),
    }
}

impl WorkerResult {
    fn render(mut self, load: &Load, mut claim: Option<crate::evidence::Claim>) -> Result<Value> {
        let detailed = matches!(load, Load::Record(_) | Load::Context);
        if let Some(v) = self.verification.as_mut()
            && detailed
        {
            v.claim = claim.take();
        } else if !detailed {
            self.verification = None;
        }
        if matches!(load, Load::Record(_)) {
            return Ok(serde_json::to_value(self)?);
        }
        // A list should never serialize the full proof source or job inputs.
        let mut result = json!({"status":self.status});
        if let Some(error) = self.error {
            result["error"] = error.into();
        }
        for (key, value) in self.diagnostics {
            if matches!(key.as_str(), "error" | "errors" | "goals" | "gaps")
                || match load {
                    Load::Summary => matches!(key.as_str(), "exports" | "warnings" | "info"),
                    Load::Context => key == "delta",
                    _ => false,
                }
            {
                result[key] = value;
            }
        }
        if let Some(receipt) = self.verification {
            result["verification"] = serde_json::to_value(receipt)?;
        }
        if !detailed && let Some(claim) = claim {
            result["verification"] = json!(claim);
        }
        Ok(result)
    }
}
