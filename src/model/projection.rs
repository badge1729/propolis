//! One projection of a saved revision and the evidence that may speak for it.
use super::{Graph, Kind, Record};
use crate::evidence::WorkerResult;
use crate::evidence::{Conclusion, Conclusions, Resolution};
use crate::protocol::{Op, Query};
use crate::store::{Job, Outcome, Phase, Store};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    Stale,
    Active,
    Replayed,
    Refuted,
    Checked,
    Finished,
    Saved,
    NeedsAttention,
    Open,
    Conditional,
    Other,
}

impl State {
    pub fn resolved(self) -> bool {
        matches!(self, Self::Replayed | Self::Refuted)
    }

    pub fn complete(self) -> bool {
        self.resolved() || matches!(self, Self::Checked | Self::Finished | Self::Saved)
    }
}

impl From<super::Verdict> for State {
    fn from(verdict: super::Verdict) -> Self {
        match verdict {
            super::Verdict::Replayed => Self::Replayed,
            super::Verdict::Refuted => Self::Refuted,
            super::Verdict::Conditional => Self::Conditional,
        }
    }
}
impl From<Outcome> for State {
    fn from(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Checked => Self::Checked,
            Outcome::Finished => Self::Finished,
            Outcome::Valid => Self::Other,
            Outcome::Open => Self::Open,
            Outcome::Repair
            | Outcome::Failed
            | Outcome::Cancelled
            | Outcome::Superseded
            | Outcome::Interrupted => Self::NeedsAttention,
        }
    }
}

// Query indexes use typed facts. The wire payload is only for rendering
// fields selected by the reader, including opaque worker diagnostics.
#[derive(Clone, PartialEq, serde::Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
pub(crate) struct ViewPin {
    pub id: String,
    pub rel: String,
    pub revision: Option<i64>,
    pub version: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
}

#[derive(Default)]
#[cfg_attr(
    test,
    derive(serde::Deserialize),
    serde(default, rename_all = "camelCase")
)]
pub(crate) struct Facts {
    #[cfg_attr(test, serde(skip))]
    pub finish: Option<Finish>,
    pub id: String,
    pub root: String,
    pub revision: Option<i64>,
    pub version: Option<i64>,
    pub links: Vec<ViewPin>,
    pub proofs: Vec<String>,
    #[cfg_attr(test, serde(skip))]
    pub job: Option<Box<Job>>,
    pub area: String,
    pub agent: String,
    pub tag: String,
    pub scope: String,
    pub previously_checked: Option<bool>,
    pub certified: Option<bool>,
    pub revised: bool,
    pub preview: bool,
    pub signature_truncated: bool,
    pub has_witness: bool,
    pub warning: bool,
    pub validation_failed: bool,
}
pub(crate) struct ViewRecord {
    pub kind: Kind,
    pub state: State,
    pub facts: Facts,
    pub fields: Fields,
}

// This is the part of a projection needed only for presentation. It has no
// independent identity, pins or authority to decide how an agent should finish.
#[derive(Default)]
pub(crate) struct Fields {
    pub body: super::Body,
    title: String,
    pub content: String,
    updated: String,
    pub result: Option<Box<WorkerResult>>,
    check: Option<Value>,
    trace: Option<Value>,
    pub signature: Option<String>,
    pinned: Option<bool>,
    status: Option<String>,
    validation: Option<Outcome>,
    changed: Vec<crate::store::JobLink>,
    #[cfg(test)]
    pub fixture: Option<Value>,
}

enum Load {
    Record(Option<Box<Job>>),
    Snapshot { traces: bool },
    Context,
    Summary,
}

// Values here are opaque presentation payloads. Only typed states can
// resolve a statement or authorize a finish suggestion.
enum Progress<'a> {
    Draft,
    Stale(Vec<super::ScopedLink<'a>>),
    Active(Phase),
    Completed(Outcome),
    Proof(Conclusion<'a>),
}

pub(crate) struct Projected<'a> {
    pub record: &'a Record,
    pub preview: bool,
    progress: Progress<'a>,
    resolution: Resolution<'a>,
    pinned: Option<bool>,
    revised: bool,
    finish: Option<Finish>,
    signature: Option<Option<String>>,
    job: Option<Box<Job>>,
    result: Option<Box<WorkerResult>>,
    check: Option<Value>,
    historical: Option<bool>,
    trace: Option<Value>,
    certified: Option<bool>,
}

impl<'a> Projected<'a> {
    fn new(record: &'a Record) -> Self {
        Self {
            record,
            preview: false,
            progress: Progress::Draft,
            resolution: Resolution::Open,
            pinned: None,
            revised: false,
            finish: None,
            signature: None,
            job: None,
            result: None,
            check: None,
            historical: None,
            trace: None,
            certified: None,
        }
    }

    fn resolve(&mut self, solved: &Conclusions<'a>) {
        self.resolution = solved.resolve(self.record, self.revised);
    }

    pub fn render(self) -> Result<Value> {
        self.into_view()?.render()
    }

    pub(crate) fn into_view(self) -> Result<ViewRecord> {
        let kind = self.record.kind();
        let mut state = match kind {
            Kind::Statement | Kind::Problem => State::Open,
            Kind::Definition | Kind::Proof => State::Other,
            _ => State::Saved,
        };
        let r = self.record;
        let mut facts = Facts {
            id: r.id.clone(),
            root: r.root.clone(),
            revision: Some(r.revision),
            version: Some(r.version),
            area: r.area.clone(),
            agent: r.agent.clone(),
            tag: r.tag.clone(),
            scope: r.scope.clone(),
            links: r
                .links
                .iter()
                .map(|l| ViewPin {
                    id: l.id.clone(),
                    rel: l.rel.clone(),
                    revision: Some(l.revision),
                    version: Some(l.version),
                    pinned: r.frozen_input(l),
                })
                .collect(),
            finish: self.finish,
            previously_checked: self.historical,
            certified: self.certified,
            revised: self.revised,
            job: self.job,
            preview: self.preview,
            signature_truncated: matches!(self.signature, Some(None)),
            has_witness: r.witness().is_some(),
            ..Default::default()
        };
        let mut fields = Fields {
            body: r.body.clone(),
            title: r.title.clone(),
            content: r.content.clone(),
            updated: r.updated.clone(),
            signature: self.signature.flatten(),
            pinned: self.pinned,
            check: self.check,
            trace: self.trace,
            ..Default::default()
        };
        if let super::Body::Proof { name, .. } = &mut fields.body {
            *name = r.lean_name();
        }
        if let Some(result) = &self.result {
            facts.warning = result
                .diagnostics
                .get("warning")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
        }
        fields.result = self.result;
        match self.progress {
            Progress::Draft => {}
            Progress::Stale(inputs) => {
                state = State::Stale;
                fields.status = Some("stale".into());
                fields.changed = inputs
                    .into_iter()
                    .map(|i| crate::store::JobLink {
                        root: i.root.into(),
                        link: i.link.clone(),
                    })
                    .collect();
            }
            Progress::Active(phase) => {
                state = State::Active;
                fields.status = Some(
                    if phase == Phase::Queued {
                        "pending"
                    } else {
                        phase.name()
                    }
                    .into(),
                );
            }
            Progress::Completed(outcome) if self.record.is_goal() => {
                facts.validation_failed = State::from(outcome) == State::NeedsAttention;
                fields.validation = Some(outcome)
            }
            Progress::Completed(outcome) => {
                state = outcome.into();
                fields.status = Some(outcome.name().into());
            }
            Progress::Proof(outcome) => {
                state = outcome.verdict.into();
                fields.status = Some(outcome.verdict.name().into());
            }
        }
        match self.resolution {
            Resolution::Open => {}
            Resolution::Conflict => {
                state = State::NeedsAttention;
                fields.status = Some("conflict".into());
            }
            Resolution::Resolved(primary, proofs) => {
                state = primary.verdict.into();
                fields.status = Some(primary.verdict.name().into());
                facts.proofs = proofs.into_iter().map(str::to_owned).collect();
            }
        }
        Ok(ViewRecord {
            kind,
            state,
            facts,
            fields,
        })
    }
}

impl ViewRecord {
    pub fn render(&self) -> Result<Value> {
        let f = &self.facts;
        let d = &self.fields;
        #[cfg(test)]
        if let Some(value) = &d.fixture {
            return Ok(value.clone());
        }
        let mut row = serde_json::to_value(&d.body)?;
        for (key, value) in [
            ("root", &f.root),
            ("id", &f.id),
            ("area", &f.area),
            ("agent", &f.agent),
            ("tag", &f.tag),
            ("scope", &f.scope),
            ("updated", &d.updated),
            ("content", &d.content),
            ("title", &d.title),
        ] {
            row[key] = value.clone().into();
        }
        row["revision"] = json!(f.revision);
        row["version"] = json!(f.version);
        let mut links = serde_json::to_value(&f.links)?;
        for link in links.as_array_mut().context("Missing links")? {
            link["root"] = f.root.clone().into();
        }
        row["links"] = links;
        row["stale"] = (self.state == State::Stale).into();
        row["status"] = d
            .status
            .as_deref()
            .unwrap_or(self.kind.initial_status())
            .into();
        for (key, value) in [
            ("preview", f.preview),
            ("revised", f.revised),
            ("signatureTruncated", f.signature_truncated),
        ] {
            if value {
                row[key] = true.into();
            }
        }
        for (key, value) in [
            ("pinned", d.pinned),
            ("previouslyChecked", f.previously_checked),
            ("certified", f.certified),
        ] {
            if let Some(flag) = value {
                row[key] = flag.into();
            }
        }
        if !f.proofs.is_empty() {
            row["proofs"] = json!(f.proofs);
        }
        if !d.changed.is_empty() {
            row["changedInputs"] = json!(d.changed);
        }
        if let Some(validation) = d.validation {
            row["validation"] = json!(validation);
        }
        if let Some(text) = &d.signature {
            row["signature"] = text.clone().into();
        }
        if let Some(job) = &f.job {
            row["job"] = serde_json::to_value(job)?;
        }
        for (key, value) in [
            ("check", d.check.as_ref()),
            ("proofTrace", d.trace.as_ref()),
        ] {
            if let Some(value) = value {
                row[key] = value.clone();
            }
        }
        if let Some(receipt) = &d.result {
            row["result"] = serde_json::to_value(receipt)?;
        }
        if let Some(finish) = f.finish {
            if let Some(message) = finish.message() {
                row["completion"] = message.into();
            }
            if let Some(request) = f.finish_request() {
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
}
impl Facts {
    pub fn finish_request(&self) -> Option<Value> {
        let op = match self.finish? {
            Finish::Review => return None,
            Finish::Finalize => "finalize",
            Finish::Check => "check",
        };
        let mut request = json!({"op":op,"root":self.root,"id":self.id,"revision":self.revision});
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
    pub environment: &'a dyn Fn() -> &'a str,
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

    pub(crate) fn focus_row(
        &self,
        db: &Store,
        session: Option<(&str, &str)>,
        id: &str,
    ) -> Result<ViewRecord> {
        self.subject_row(db, session, self.get(id)?, None)
    }

    pub(crate) fn subject_row(
        &self,
        db: &Store,
        session: Option<(&str, &str)>,
        subject: &Record,
        receipt: Option<Job>,
    ) -> Result<ViewRecord> {
        if let Some(receipt) = &receipt {
            let job = receipt;
            ensure!(
                !job.scratch
                    && job.root == subject.root
                    && job.subject == subject.id
                    && job.revision == subject.revision
                    && job.version == subject.version,
                "Receipt does not belong to this submission"
            );
        }
        let resolve = || session.map_or("", |(_, env)| env);
        let live = session.map(|(epoch, _)| Live {
            epoch,
            environment: &resolve,
        });
        let mut solved = Conclusions::default();
        if subject.is_goal()
            && let Some((epoch, env)) = session
        {
            for r in &self.records {
                if r.kind() == Kind::Proof
                    && r.target().is_some_and(|l| l.id == subject.id)
                    && !self.stale.contains(&r.id)
                    && let Some(outcome) = r.live_proof(db, epoch, env)?
                {
                    solved.add(outcome);
                }
            }
        }
        let mut row = self.project(
            db,
            live,
            subject,
            Load::Record(receipt.map(Box::new)),
            &mut None,
            &mut solved,
        )?;
        row.resolve(&solved);
        row.into_view()
    }

    pub(crate) fn view<'a>(
        &'a self,
        db: &Store,
        session: Option<Live<'_>>,
        previews: Option<&HashSet<String>>,
        q: &Query,
    ) -> Result<Vec<Projected<'a>>> {
        let mut rows = Vec::with_capacity(self.records.len());
        let mut objective = None;
        let mut solved = Conclusions::default();
        for r in &self.records {
            let load = match q.op {
                _ if previews.is_none() => Load::Record(None),
                Op::Snapshot => Load::Snapshot { traces: !q.compact },
                Op::Context if q.id.as_deref().unwrap_or(&r.root) == r.id => Load::Record(None),
                Op::Context => Load::Context,
                _ => Load::Summary,
            };
            let mut row = self.project(db, session, r, load, &mut objective, &mut solved)?;
            if previews.is_some_and(|p| p.contains(&r.id)) {
                row.preview = true;
            }
            rows.push(row);
        }
        for row in &mut rows {
            row.resolve(&solved);
        }
        Ok(rows)
    }

    fn project<'a>(
        &self,
        db: &Store,
        session: Option<Live<'_>>,
        r: &'a Record,
        mut load: Load,
        objective: &mut Option<(i64, Objective)>,
        solved: &mut Conclusions<'a>,
    ) -> Result<Projected<'a>> {
        let mut row = Projected::new(r);
        let detailed = matches!(load, Load::Record(_) | Load::Context);
        if r.kind() == Kind::Problem {
            row.pinned = Some(db.sealed(r)?);
            if detailed {
                row.offer_finish(db, objective)?;
            } else {
                row.revised = !db.matches_opening(&r.root, r.version)?;
            }
        }
        if self.stale.contains(&r.id) {
            row.progress = Progress::Stale(
                r.live_inputs()
                    .filter(|l| {
                        self.stale.contains(&l.id)
                            || !self.get(&l.id).is_ok_and(|n| n.version == l.version)
                    })
                    .map(|link| r.scoped(link))
                    .collect(),
            );
            if detailed && r.objective_target().is_some() && self.refresh_order(db, r, None).is_ok()
            {
                row.offer_finish(db, objective)?;
            }
            return Ok(row);
        }
        if r.kind() == Kind::Proof && !matches!(load, Load::Snapshot { .. }) {
            row.signature = Some(self.signature(r)?);
        }
        if r.is_lean() || r.kind() == Kind::Program {
            let job = match &mut load {
                Load::Record(slot) if slot.is_some() => slot.take().map(|job| *job),
                _ => db.latest(r)?,
            };
            if let Some(job) = job {
                row.apply_job(db, session, &load, job)?;
            }
        }
        if let Progress::Proof(outcome) = row.progress {
            solved.add(outcome);
        }
        if detailed && r.kind() == Kind::Proof {
            row.offer_finish(db, objective)?;
        }
        Ok(row)
    }
}

impl Record {
    pub(crate) fn draft_reply(&self, db: &Store) -> Result<Value> {
        let mut row = Projected::new(self);
        row.offer_finish(db, &mut None)?;
        row.render()
    }
}

impl Projected<'_> {
    fn offer_finish(&mut self, db: &Store, cached: &mut Option<(i64, Objective)>) -> Result<()> {
        let r = self.record;
        let version = if r.kind() == Kind::Problem {
            r.version
        } else if let Some(target) = r.objective_target()
            && match self.progress {
                Progress::Draft | Progress::Stale(_) => true,
                Progress::Proof(proof) => !proof.certified,
                _ => false,
            }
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

    fn apply_job(
        &mut self,
        db: &Store,
        session: Option<Live<'_>>,
        load: &Load,
        mut raw: Job,
    ) -> Result<()> {
        let r = self.record;
        let output = raw.result.take();
        let job = &raw;
        let program = r.kind() == Kind::Program;
        let current = session
            .filter(|s| !program && job.epoch.as_deref() == Some(s.epoch))
            .map(|s| (s.epoch, (s.environment)()))
            .filter(|(epoch, env)| job.current(epoch, env));
        if !program && current.is_none() {
            self.historical = Some(job.checked());
            if matches!(load, Load::Snapshot { traces: true } | Load::Record(_))
                && r.kind() == Kind::Proof
                && job.checked()
                && let Ok(Some(mut old)) = db.latest_result(r)
                && let Some(env) = job.environment.as_deref()
                && let Ok(check) = old.take_result()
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
            self.progress = Progress::Active(job.status);
        } else if !full
            && program
            && let Some(outcome) = job.outcome
        {
            self.progress = Progress::Completed(outcome);
            self.result = Some(Box::new(WorkerResult::terminal(outcome, None)));
            self.preview = true;
        } else {
            let result = match output {
                Some(result) => *result,
                None => db.job(&job.id, false)?.take_result()?,
            };
            if program {
                self.progress = Progress::Completed(result.status);
                self.result = Some(Box::new(result));
            } else {
                let mut check = result;
                self.progress = Progress::Completed(check.status);
                if r.kind() == Kind::Proof && check.status == Outcome::Checked {
                    let (epoch, env) = current.context("Missing verifier session")?;
                    let detail = r.objective_target().is_some() || !matches!(load, Load::Summary);
                    let evidence = r.evaluate(
                        db,
                        epoch,
                        env,
                        job.mode.context("Missing Lean mode")?,
                        &mut check,
                        detail,
                    )?;
                    if detail {
                        self.certified = Some(evidence.certified);
                    }
                    if matches!(load, Load::Snapshot { traces: true }) {
                        self.trace = check.proof_trace.take();
                    }
                    self.progress = Progress::Proof(evidence);
                }
                self.preview = !full;
                let claim = if let Progress::Proof(proof) = self.progress {
                    Some(proof.claim())
                } else {
                    None
                };
                self.check = Some(check.render(load, claim)?);
            }
        }
        self.job = Some(Box::new(raw));
        Ok(())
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
