//! Durable job requests, indexed metadata and results.
use super::{Store, digest, research};
use crate::{Record, now};
use anyhow::{Context, Result, ensure};
use rusqlite::{Row, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Debug, Hash)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Lane {
    Lean,
    Program,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Phase {
    Queued,
    Starting,
    Running,
    Finished,
    Failed,
    Cancelled,
    Interrupted,
    Superseded,
}

impl Phase {
    pub(super) fn parse(raw: &str) -> Result<Self> {
        use serde::de::value::{Error, StrDeserializer};
        Ok(Self::deserialize(StrDeserializer::<Error>::new(raw))?)
    }

    // The scheduler and durable history accept exactly the same edges.
    pub(super) fn advance(previous: Option<Self>, next: Self, lane: Lane) -> Result<Self> {
        use Phase::*;
        let valid = match next {
            Queued => previous.is_none(),
            Starting => previous == Some(Queued) && lane == Lane::Lean,
            Running => previous == Some(if lane == Lane::Lean { Starting } else { Queued }),
            Finished => previous == Some(Running),
            Failed | Cancelled | Interrupted | Superseded => previous.is_some_and(Self::active),
        };
        ensure!(
            valid,
            "Invalid job transition from {previous:?} to {next:?}"
        );
        Ok(next)
    }
    pub fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Starting | Self::Running)
    }
}

impl Lane {
    pub fn name(self) -> &'static str {
        match self {
            Self::Lean => "lean",
            Self::Program => "program",
        }
    }
}
impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Finished => "finished",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
            Self::Superseded => "superseded",
        }
    }
}

// A worker's verdict and the queue's lifecycle are different. In particular
// a Lean repair is a finished check, never an execution failure.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Outcome {
    Checked,
    Valid,
    Repair,
    Open,
    Finished,
    Failed,
    Cancelled,
    Interrupted,
    Superseded,
}

impl Outcome {
    pub fn name(self) -> &'static str {
        match self {
            Self::Checked => "checked",
            Self::Valid => "valid",
            Self::Repair => "repair",
            Self::Open => "open",
            Self::Finished => "finished",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
            Self::Superseded => "superseded",
        }
    }
    fn phase(self, lane: Lane) -> Result<Phase> {
        Ok(match self {
            Self::Checked | Self::Valid | Self::Repair | Self::Open if lane == Lane::Lean => {
                Phase::Finished
            }
            Self::Finished if lane == Lane::Program => Phase::Finished,
            Self::Failed => Phase::Failed,
            Self::Cancelled => Phase::Cancelled,
            Self::Interrupted => Phase::Interrupted,
            Self::Superseded => Phase::Superseded,
            _ => anyhow::bail!("Job outcome belongs to a different lane"),
        })
    }
}

// Storage and worker adapters decode once. The queue owns the validated
// identity throughout dispatch, cancellation, completion and inspection.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub(crate) struct JobLink {
    pub root: String,
    #[serde(flatten)]
    pub link: crate::Link,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Job {
    #[serde(flatten)]
    pub attempt: Attempt,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub epoch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_hash: Option<String>,
}

impl std::ops::Deref for Job {
    type Target = Attempt;
    fn deref(&self) -> &Attempt {
        &self.attempt
    }
}

impl std::ops::DerefMut for Job {
    fn deref_mut(&mut self) -> &mut Attempt {
        &mut self.attempt
    }
}

// The database stores this attempt inside Job. The v2 archive adapter owns
// its field layout and never receives the service epoch or storage hashes.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Attempt {
    pub id: String,
    pub root: String,
    pub subject: String,
    pub lane: Lane,
    pub revision: i64,
    pub version: i64,
    pub status: Phase,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scratch: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scoped: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<JobLink>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objective_version: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objective_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objective_revision: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<crate::lean::Mode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submitted: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starting: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<JobLink>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pins: Option<Vec<JobLink>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub witness: Option<Value>,
    // Preserve worker payloads verbatim until the lane-specific decoder or export.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub request: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Box<WorkerResult>>,
    #[serde(flatten)]
    pub extensions: std::collections::BTreeMap<String, Value>,
}

pub(crate) use crate::evidence::WorkerResult;

enum Transition<'a> {
    Claim,
    Ready,
    Complete(&'a WorkerResult, Option<(i64, &'a str)>),
}

impl Job {
    pub fn take_result(&mut self) -> Result<WorkerResult> {
        self.result.take().map(|v| *v).context("Missing job result")
    }

    pub fn from_metadata(job: Self, root: &str) -> Result<Self> {
        ensure!(
            job.root == root && job.request.is_null() && job.result.is_none(),
            "Invalid metadata envelope"
        );
        job.validate()?;
        Ok(job)
    }
    fn validate(&self) -> Result<()> {
        let key = self;
        ensure!(
            self.target
                .iter()
                .chain(&self.requires)
                .chain(self.pins.iter().flatten())
                .all(|p| p.root == self.root),
            "Job reference belongs to another investigation"
        );
        ensure!(
            !key.id.is_empty()
                && !key.root.is_empty()
                && !key.subject.is_empty()
                && key.version > 0
                && key.revision >= key.version,
            "Invalid job identity"
        );
        ensure!(
            key.status != Phase::Starting || key.lane == Lane::Lean,
            "Invalid job startup"
        );
        if let Some(outcome) = key.outcome {
            ensure!(
                outcome.phase(key.lane)? == key.status,
                "Job outcome mismatch for {}",
                key.id
            );
        }
        Ok(())
    }

    pub fn needs_proof_work(&self) -> bool {
        matches!(self.outcome, Some(Outcome::Open | Outcome::Repair))
    }

    pub fn program_finished(&self) -> bool {
        self.lane == Lane::Program && self.status == Phase::Finished
    }

    pub fn checked(&self) -> bool {
        self.outcome == Some(Outcome::Checked)
    }

    fn next(&self, action: &Transition<'_>) -> Result<Phase> {
        let next = match action {
            Transition::Claim if self.lane == Lane::Lean => Phase::Starting,
            Transition::Claim => Phase::Running,
            Transition::Ready if self.status == Phase::Starting => Phase::Running,
            Transition::Ready => anyhow::bail!("Job is not starting"),
            Transition::Complete(result, _) => result.status.phase(self.lane)?,
        };
        Phase::advance(Some(self.status), next, self.lane)
    }
}

// Receipt references can only identify inputs in the submitted investigation.
fn scope_receipt(receipt: &mut WorkerResult, root: &str) -> Result<()> {
    let value = &mut receipt.diagnostics;
    let bind = |link: &mut Value| -> Result<()> {
        ensure!(
            link.is_object() && link.get("root").is_none_or(|v| v == root),
            "Job reference belongs to another investigation"
        );
        link["root"] = json!(root);
        Ok(())
    };
    if let Some(target) = value.get_mut("target").filter(|v| v.is_object()) {
        bind(target)?;
    }
    for field in ["pins", "requires"] {
        if let Some(links) = value.get_mut(field).and_then(Value::as_array_mut) {
            links.iter_mut().try_for_each(bind)?;
        }
    }
    if let Some(links) = receipt.reused.as_mut().and_then(Value::as_array_mut) {
        links.iter_mut().try_for_each(bind)?;
    }
    Ok(())
}

// Recovery and queue claims must never overwrite an existing result, even
// when only the metadata is needed. Leave the payload in SQLite until read.
const JOB_COLUMNS: &str =
    "id,root,subject,version,lane,status,metadata,result IS NOT NULL AS has_result";
const LATEST: &str = "root=?1 AND subject=?2 AND version=?3
    AND json_extract(metadata,'$.scratch') IS NOT 1 ORDER BY rowid DESC LIMIT 1";

// Leave space for timestamps, lifecycle fields and a terminal error. Even if
// a result proves too large, cancellation and recovery can still complete.
const TERMINAL_RESERVE: usize = 4096;

enum Detail {
    Metadata,
    Output,
    Full,
}

// The scheduler uses indexed columns and readers use typed metadata. A
// disagreement can leave a waiter expecting a job that will never run.
fn decode_job(row: &Row<'_>) -> Result<(Job, Option<String>)> {
    let id = row.get_ref("id")?.as_str()?;
    ensure!(
        row.get_ref("status")?.as_str()? != "quarantined",
        "Job {id} is quarantined. Verify the workspace and recover from a known good copy"
    );
    let root = row.get_ref("root")?.as_str()?;
    let mut job = Job::from_metadata(
        serde_json::from_str(row.get_ref("metadata")?.as_str()?)
            .context("Malformed job metadata")?,
        root,
    )?;
    ensure!(
        job.id == id
            && job.subject == row.get_ref("subject")?.as_str()?
            && job.version == row.get::<_, i64>("version")?
            && job.lane.name() == row.get_ref("lane")?.as_str()?
            && job.status.name() == row.get_ref("status")?.as_str()?,
        "Job metadata mismatch for {id}"
    );
    let has_result: bool = row.get("has_result")?;
    ensure!(
        job.input_hash.is_some()
            && job.result_hash.is_some() == has_result
            && job.outcome.is_some() == has_result
            && job.status.active() != has_result,
        "Incomplete job metadata for {id}"
    );
    let checksum = job.result_hash.take();
    Ok((job, checksum))
}

// unpack() verifies object bytes. Compare the reference itself as well,
// so an intact payload belonging to another job cannot be substituted.
fn payload_hash(payload: &str) -> String {
    match payload.strip_prefix('#') {
        Some(hash) => hash.to_owned(),
        None => digest(payload.as_bytes()),
    }
}

impl Store {
    fn job_metadata(
        &self,
        filter: &'static str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<Job>> {
        let mut stmt = self
            .db
            .prepare_cached(&format!("SELECT {JOB_COLUMNS} FROM jobs WHERE {filter}"))?;
        let mut rows = stmt.query(params)?;
        let mut jobs = Vec::new();
        while let Some(row) = rows.next()? {
            jobs.push(decode_job(row)?.0);
        }
        Ok(jobs)
    }

    pub fn has_job(&self, root: &str, id: &str, subject: Option<&str>) -> Result<bool> {
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM jobs WHERE root=?1 AND id=?2 AND (?3 IS NULL OR subject=?3))",params![root,id,subject],|r|r.get(0))?)
    }
    pub fn jobs_for(
        &self,
        root: &str,
        subject: Option<&str>,
        limit: i64,
        offset: i64,
        anchor: Option<&str>,
    ) -> Result<Vec<Job>> {
        self.job_metadata(
            "root=?1 AND (?2 IS NULL OR subject=?2) AND (?5 IS NULL OR rowid < (SELECT rowid FROM jobs WHERE id=?5)) ORDER BY rowid DESC LIMIT ?3 OFFSET ?4",
            params![root, subject, limit, offset,anchor],
        )
    }

    pub fn pending_jobs(&self, root: Option<&str>) -> Result<Vec<Job>> {
        self.job_metadata(
            "status IN ('queued','starting','running') AND (?1 IS NULL OR root=?1) ORDER BY rowid",
            [root],
        )
    }

    pub(super) fn interrupt_pending_jobs(&self) -> Result<()> {
        // Recovery must never load or relaunch a pending request.
        let result = WorkerResult::terminal(
            Outcome::Interrupted,
            Some("Service interrupted before completion.".into()),
        );
        for mut job in self.pending_jobs(None)? {
            self.complete(&mut job, &result)?;
        }
        Ok(())
    }

    pub fn cancel_queued(&self) -> Result<()> {
        self.atomic(|| {
            let result = WorkerResult::terminal(Outcome::Cancelled, None);
            for mut job in self.job_metadata("status='queued'", [])? {
                self.complete(&mut job, &result)?;
            }
            Ok(())
        })
    }

    fn request(&self, job: &Job, row: &Row<'_>) -> Result<Value> {
        let payload = row.get_ref("request")?.as_str()?;
        ensure!(
            job.input_hash.as_ref() == Some(&payload_hash(payload)),
            "Job input hash mismatch"
        );
        self.unpack(payload)
    }

    fn lookup_job(
        &self,
        filter: &'static str,
        args: impl rusqlite::Params,
        detail: Detail,
    ) -> Result<Option<Job>> {
        let columns = match detail {
            Detail::Metadata => "",
            Detail::Output => ",result",
            Detail::Full => ",request,result",
        };
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT {JOB_COLUMNS}{columns} FROM jobs WHERE {filter}"
        ))?;
        let mut rows = stmt.query(args)?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let (mut job, checksum) = decode_job(row)?;
        if matches!(detail, Detail::Metadata) {
            return Ok(Some(job));
        }
        if matches!(detail, Detail::Full) {
            job.request = self.request(&job, row)?;
        }
        if let Some(expected) = checksum {
            let data = row.get_ref("result")?.as_str()?;
            ensure!(
                expected == payload_hash(data),
                "Job result hash mismatch for {}",
                job.id
            );
            let mut receipt: WorkerResult = self.unpack(data)?;
            let key = &job;
            scope_receipt(&mut receipt, &key.root)?;
            let outcome = receipt.status;
            ensure!(
                outcome.phase(key.lane)? == key.status && key.outcome == Some(outcome),
                "Job outcome mismatch for {}",
                job.id
            );
            job.result = Some(Box::new(receipt));
        }
        Ok(Some(job))
    }

    pub fn job(&self, id: &str, full: bool) -> Result<Job> {
        let detail = if full { Detail::Full } else { Detail::Output };
        self.lookup_job("id=?1", [id], detail)?
            .context("Unknown job")
    }

    pub fn job_summary(&self, id: &str) -> Result<Job> {
        self.lookup_job("id=?1", [id], Detail::Metadata)?
            .context("Unknown job")
    }

    /// A scoped trial carries its evidence with its immutable request. Load
    /// it only on the final read, never on each scheduler poll or listing.
    pub fn receipt(&self, metadata: Job, full: bool) -> Result<Job> {
        if metadata.status.active() && !full {
            return Ok(metadata);
        }
        let mut job = self.job(&metadata.id, full || metadata.scoped)?;
        if job.lane == Lane::Program && !job.request.is_null() {
            #[derive(Deserialize)]
            struct Trial {
                scope: Option<String>,
                #[serde(default)]
                inputs: Vec<TrialInput>,
            }
            #[derive(Deserialize)]
            struct TrialInput {
                #[serde(rename = "testScope")]
                scope: Option<String>,
                witness: Option<Value>,
            }
            let trial: Trial = Deserialize::deserialize(&job.request)?;
            let first = trial.inputs.into_iter().next();
            job.scope = trial.scope.or_else(|| first.as_ref()?.scope.clone());
            job.witness = first.and_then(|i| i.witness);
            if !full {
                job.request = Value::Null;
            }
        }
        Ok(job)
    }

    pub fn latest(&self, r: &Record) -> Result<Option<Job>> {
        self.lookup_job(LATEST, params![r.root, r.id, r.version], Detail::Metadata)
    }

    pub fn latest_result(&self, r: &Record) -> Result<Option<Job>> {
        self.lookup_job(LATEST, params![r.root, r.id, r.version], Detail::Output)
    }

    /// Development checks preserve the latest certificate. An unsuccessful
    /// recertification supersedes it, even if a later ordinary check succeeds.
    pub fn certificate(&self, r: &Record, epoch: &str, env: &str) -> Result<Option<Job>> {
        self.lookup_job(
            "rowid=(SELECT rowid FROM jobs
                    WHERE root=?1 AND subject=?2 AND version=?3 AND lane='lean'
                      AND json_extract(metadata,'$.scratch') IS NOT 1
                      AND json_extract(metadata,'$.mode')='certify'
                      AND json_extract(metadata,'$.epoch')=?4
                      AND json_extract(metadata,'$.environment')=?5
                    ORDER BY rowid DESC LIMIT 1)
             AND status='finished'
             AND json_extract(metadata,'$.outcome')='checked'",
            params![r.root, r.id, r.version, epoch, env],
            Detail::Full,
        )
    }

    pub fn submit(&self, job: &mut Job, req: &impl Serialize) -> Result<()> {
        ensure!(
            job.status == Phase::Queued && job.result_hash.is_none(),
            "Expected a queued job"
        );
        self.atomic(|| {
            self.insert_attempt(job, req, None)?;
            self.job_event(job)
        })
    }

    pub(super) fn insert_attempt(
        &self,
        job: &mut Job,
        req: &impl Serialize,
        result: Option<&WorkerResult>,
    ) -> Result<()> {
        job.validate()?;
        let request = serde_json::to_string(req)?;
        let request_bytes = request.len();
        research::check_size(request_bytes)?;
        let request = self.packed(request)?;
        job.input_hash = Some(payload_hash(&request));
        let result = result
            .map(|r| self.packed(serde_json::to_string(r)?))
            .transpose()?;
        let mut metadata = job.clone();
        metadata.result_hash = result.as_deref().map(payload_hash);
        let metadata = serde_json::to_string(&metadata)?;
        // Imports have already passed the actual v2 line limit. Reserve room
        // only on new submissions whose result is still unknown.
        if job.status == Phase::Queued {
            research::check_size(request_bytes + metadata.len() + TERMINAL_RESERVE)?;
        }
        self.db.execute(
            "INSERT INTO jobs(id,root,subject,version,lane,status,metadata,request,result)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                job.id,
                job.root,
                job.subject,
                job.version,
                job.lane.name(),
                job.status.name(),
                metadata,
                request,
                result
            ],
        )?;
        Ok(())
    }

    fn job_event(&self, job: &Job) -> Result<()> {
        if job.scratch {
            return Ok(());
        }
        self.event(super::Activity {
            root: job.root.clone(),
            id: job.subject.clone(),
            revision: job.revision,
            agent: job.agent.clone(),
            kind: "job".into(),
            job: Some(job.id.clone()),
            status: job.status.name().into(),
            title: job.title.clone(),
            updated: job.updated.clone(),
            extra: Default::default(),
        })
    }

    pub fn mark_running(&self, job: &mut Job) -> Result<()> {
        self.transition(job, Transition::Ready)
    }

    #[cfg(test)]
    pub fn finish_job(&self, job: &mut Job, result: &Value) -> Result<()> {
        self.complete(job, &WorkerResult::deserialize(result)?)
    }

    // Storage tests also exercise synthetic attempts without Lean subjects.
    #[cfg(test)]
    pub fn finish_fixture(&self, job: &mut Job, result: &Value) -> Result<()> {
        self.transition(
            job,
            Transition::Complete(&WorkerResult::deserialize(result)?, None),
        )
    }

    pub fn complete(&self, job: &mut Job, result: &WorkerResult) -> Result<()> {
        let binding = if !job.scratch && matches!(result.status, Outcome::Checked | Outcome::Valid)
        {
            self.job(&job.id, true)?.evidence(self, result)?
        } else {
            None
        };
        self.transition(job, Transition::Complete(result, binding))
    }

    fn transition(&self, job: &mut Job, action: Transition<'_>) -> Result<()> {
        let before = &*job;
        let status = before.next(&action)?;
        let mut updated = job.clone();
        updated.status = status;
        updated.updated = Some(now());
        match status {
            Phase::Starting => updated.starting = updated.updated.clone(),
            Phase::Running => updated.started = updated.updated.clone(),
            _ => (),
        }
        self.atomic(|| {
            // Check the entire submitted identity under the same transaction
            // as the update. A stale worker cannot replace the environment,
            // change a target or promote a scratch receipt to a saved proof.
            ensure!(
                self.job_summary(&before.id)? == *job,
                "Stale or inconsistent job {}",
                before.id
            );
            let payload = if let Transition::Complete(receipt, _) = action {
                let data = serde_json::to_string(receipt)?;
                updated.outcome = Some(receipt.status);
                updated.elapsed_ms = receipt.elapsed_ms;
                // The stored input digest alone covers the v2 attempt wrapper
                // and the request/result field names omitted from metadata.
                if data.len() > TERMINAL_RESERVE / 2 {
                    research::check_size(
                        self.request_size(&job.id)?
                            + data.len()
                            + serde_json::to_string(&updated)?.len(),
                    )?;
                }
                let data = self.packed(data)?;
                updated.result_hash = Some(payload_hash(&data));
                Some(data)
            } else {
                None
            };
            updated.validate()?;
            let key = &updated;
            let changed = self.db.execute(
                "UPDATE jobs SET status=?1, metadata=?2, result=?3 WHERE id=?4 AND status=?5",
                params![
                    updated.status.name(),
                    serde_json::to_string(&updated)?,
                    payload,
                    key.id,
                    job.status.name()
                ],
            )?;
            ensure!(changed == 1, "Unknown or inconsistent job {}", key.id);
            if let Transition::Complete(_, Some((version, hash))) = action {
                self.seal(&key.root, version, hash)?;
            }
            self.job_event(key)
        })?;
        updated.result_hash = None;
        *job = updated;
        Ok(())
    }

    /// Drive synthetic workers through the same claims as production.
    #[cfg(test)]
    pub fn claim_for_test(&self, job: &mut Job) -> Result<()> {
        let (mut claimed, _) = self.pick(job.lane)?.context("No queued job")?;
        assert_eq!(claimed.id, job.id);
        if job.lane == Lane::Lean {
            self.mark_running(&mut claimed)?;
        }
        *job = claimed;
        Ok(())
    }

    pub fn pick(&self, lane: Lane) -> Result<Option<(Job, Value)>> {
        loop {
            let (mut job, request) = {
                let mut stmt = self.db.prepare_cached(&format!(
                "SELECT {JOB_COLUMNS},request FROM jobs WHERE lane=?1 AND status='queued' ORDER BY rowid LIMIT 1"
            ))?;
                let mut rows = stmt.query([lane.name()])?;
                let Some(row) = rows.next()? else {
                    return Ok(None);
                };
                let (job, _) = match decode_job(row) {
                    Ok(entry) => entry,
                    Err(error) => {
                        // Preserve the damaged envelope verbatim for diagnosis. Never execute
                        // it, or manufacture a result from untrusted identity fields.
                        let id = row.get::<_, String>("id")?;
                        drop(rows);
                        self.db.execute(
                            "UPDATE jobs SET status='quarantined' WHERE id=?1 AND status='queued'",
                            [&id],
                        )?;
                        eprintln!(
                            "Quarantined unreadable job {id}. Verify the workspace: {error:#}"
                        );
                        continue;
                    }
                };
                let request = self.request(&job, row);
                (job, request)
            };
            let request = match request {
                Ok(req) => req,
                Err(err) => {
                    self.complete(
                        &mut job,
                        &WorkerResult::terminal(Outcome::Failed, Some(err.to_string())),
                    )?;
                    continue;
                }
            };
            self.transition(&mut job, Transition::Claim)?;
            return Ok(Some((job, request)));
        }
    }
}
