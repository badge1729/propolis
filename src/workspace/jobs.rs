//! Run jobs without the writer lock, then commit only current results.
use super::{Shared, State, Workspace};
use crate::{
    Kind, Record, experiment, lean,
    model::Graph,
    now,
    protocol::{Op, Query},
    reading,
    store::{Job, JobLink, Lane, Outcome, Phase, WorkerResult},
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

#[cfg(test)]
mod tests;

/// Read the scheduling fields independently of the worker payload.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Submission<'a> {
    #[serde(default)]
    scratch: bool,
    #[serde(default)]
    pin: bool,
    mode: Option<lean::Mode>,
    scope: Option<&'a str>,
    timeout_ms: Option<u64>,
    compare_to: Option<&'a str>,
}

pub(super) trait Planned: serde::Serialize {
    fn submission(&self) -> Result<Submission<'_>>;
    fn same_inputs(&self, previous: &Value) -> Result<bool>;
}

impl Planned for crate::plan::Plan<'_> {
    fn same_inputs(&self, previous: &Value) -> Result<bool> {
        Ok(self.matches_proof(&lean::Submission::deserialize(previous)?))
    }

    fn submission(&self) -> Result<Submission<'_>> {
        Ok(Submission {
            scratch: self.scratch,
            pin: self.pin,
            mode: self.mode(),
            scope: self.scope(),
            timeout_ms: self.timeout_ms,
            compare_to: self.compare_to.as_deref(),
        })
    }
}

// Test workers also submit historical and intentionally malformed payloads.
#[cfg(test)]
impl Planned for Value {
    fn same_inputs(&self, previous: &Value) -> Result<bool> {
        let current = lean::Submission::deserialize(self)?;
        let prior = lean::Submission::deserialize(previous)?;
        Ok(current.target.is_some_and(|target| {
            prior.matches_inputs(
                target,
                &current.modules,
                &current.definitions,
                &current.helpers,
            )
        }))
    }

    fn submission(&self) -> Result<Submission<'_>> {
        Ok(Submission::deserialize(self)?)
    }
}

// Scratch work pins its direct inputs. Saved work pins its subject.
fn inputs(job: &Job) -> Result<Vec<(&str, i64)>> {
    if job.scratch {
        Ok(job
            .pins
            .as_ref()
            .context("Missing scratch inputs")?
            .iter()
            .map(|pin| (pin.link.id.as_str(), pin.link.version))
            .collect())
    } else {
        Ok(vec![(&job.subject, job.version)])
    }
}

impl State {
    // Claiming a job and installing its process flag happen under the same
    // mutex. An active row with no owner means both result writes failed.
    fn reconcile(&self, job: &mut Job) -> Result<()> {
        let key = &*job;
        if matches!(key.status, Phase::Running | Phase::Starting)
            && !self.running.contains_key(&key.id)
        {
            self.db.complete(
                job,
                &WorkerResult::terminal(
                    Outcome::Interrupted,
                    Some("Worker exited without storing a result".into()),
                ),
            )?;
        }
        Ok(())
    }
    pub(super) fn busy(&self) -> Result<bool> {
        if !self.running.is_empty() {
            return Ok(true);
        }
        for mut job in self.db.pending_jobs(None)? {
            self.reconcile(&mut job)?;
            if job.status.active() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn scoped_job(&self, root: Option<&str>, id: &str) -> Result<Job> {
        let mut job = self.db.job_summary(id)?;
        ensure!(
            root.is_none() || root == Some(job.root.as_str()),
            "Job belongs to another investigation"
        );
        self.reconcile(&mut job)?;
        Ok(job)
    }

    // All retry paths reconcile lost receipts before testing for active work.
    pub(super) fn latest(&self, subject: &Record) -> Result<Option<Job>> {
        let mut latest = self.db.latest(subject)?;
        if let Some(job) = &mut latest {
            self.reconcile(job)?;
        }
        Ok(latest)
    }

    // A withdrawn check cannot serve a retry. The single Lean lane will
    // retire its process before claiming the replacement.
    fn active_job(&self, subject: &Record) -> Result<Option<Job>> {
        let Some(job) = self.latest(subject)? else {
            return Ok(None);
        };
        let cancelling = job.lane == Lane::Lean
            && self
                .running
                .get(&job.id)
                .is_some_and(|flag| flag.load(Ordering::Acquire));
        Ok((job.status.active() && !cancelling).then_some(job))
    }

    /// Call after a material change, before queuing any replacement job.
    /// A scoped edit need not load the rest of the investigation. Queue
    /// updates roll back with it, and the caller signals workers on commit.
    pub(super) fn withdraw(
        &self,
        root: &str,
        changed: &str,
        invalidated: &[String],
    ) -> Result<Vec<Arc<AtomicBool>>> {
        let affected: HashSet<_> = invalidated
            .iter()
            .map(String::as_str)
            .chain([changed])
            .collect();
        let mut flags = Vec::new();
        for mut job in self.db.pending_jobs(Some(root))? {
            let key = &job;
            if !inputs(key)?.iter().any(|pin| affected.contains(pin.0)) {
                continue;
            }
            if let Some(flag) = self.running.get(&key.id) {
                flags.push(flag.clone());
            } else {
                self.db
                    .complete(&mut job, &WorkerResult::terminal(Outcome::Superseded, None))?;
            }
        }
        Ok(flags)
    }

    /// Check the exact subject and its dependencies under the write lock.
    /// An unrelated missing attachment must not invalidate a successful job.
    fn outcome(
        &self,
        job: &Job,
        result: Result<WorkerResult>,
        cancelled: bool,
    ) -> Result<WorkerResult> {
        let pins = inputs(job)?;
        let ids = pins.iter().map(|pin| pin.0).collect::<Vec<_>>();
        let graph = Graph::new(
            self.db
                .inputs(&job.root, &ids)
                .context("Checking job inputs")?,
        );
        if !pins
            .iter()
            .all(|pin| graph.current(pin.0).is_ok_and(|r| pin.1 == r.version))
        {
            return Ok(WorkerResult::terminal(Outcome::Superseded, None));
        }
        if cancelled {
            return Ok(WorkerResult::terminal(Outcome::Cancelled, None));
        }
        result
    }

    fn finish(&self, job: &mut Job, mut result: WorkerResult, start: Instant) -> Result<()> {
        result.elapsed_ms = Some(start.elapsed().as_millis().try_into()?);
        if let Err(e) = self.db.complete(job, &result) {
            // A small failure can still commit if saving a large object failed.
            let mut fallback = WorkerResult::terminal(
                Outcome::Failed,
                Some(format!("Cannot accept worker output: {e:#}")),
            );
            fallback.elapsed_ms = result.elapsed_ms;
            self.db.complete(job, &fallback)?;
        }
        Ok(())
    }
}

// A busy project can go hours between Lean requests. Give an idle compiler
// its own deadline, independent of the service clock and other job lanes.
const LEAN_IDLE: Duration = Duration::from_secs(60);

struct IdleCompiler {
    engine: lean::Lean,
    expires: Instant,
}

impl IdleCompiler {
    fn retire_if_due(slot: &mut Option<Self>, now: Instant) {
        if slot.as_ref().is_some_and(|idle| idle.expires <= now) {
            *slot = None;
        }
    }
}

impl Shared {
    fn execute(
        &self,
        job: &mut Job,
        request: Value,
        cancel: &AtomicBool,
        prover: Option<&mut lean::Lean>,
    ) -> Result<WorkerResult> {
        ensure!(!cancel.load(Ordering::Acquire), "Job withdrawn");
        let Some(prover) = prover else {
            return experiment::execute(&self.project, &request, cancel);
        };
        let compare_to = Submission::deserialize(&request)?
            .compare_to
            .map(str::to_owned);
        let environment = job
            .environment
            .as_deref()
            .context("Missing queued Lean environment")?
            .to_owned();
        let subject = job.subject.clone();
        let checked = prover.check_with_ready(
            &self.project,
            request,
            cancel,
            Some(&environment),
            &subject,
            || {
                let s = self.lock();
                ensure!(
                    !s.stopping && !cancel.load(Ordering::Acquire),
                    "Job withdrawn"
                );
                s.db.mark_running(job)?;
                self.ready.notify_all();
                Ok(())
            },
        )?;
        // Decode the potentially large response and bind its trace outside
        // the writer lock. The commit still checks the exact job and inputs.
        ensure!(
            checked["environment"] == environment,
            "Lean project changed before checking"
        );
        let mut result: WorkerResult = serde_json::from_value(checked)?;
        if let Some(prior) = compare_to.as_deref() {
            let s = self.lock();
            ensure!(!cancel.load(Ordering::Acquire), "Job withdrawn");
            let previous = s.db.job(prior, false)?.take_result()?;
            drop(s);
            let delta = lean::diagnostic_delta(prior, &previous.diagnostics, &result.diagnostics);
            result.diagnostics.insert("delta".into(), delta);
        }
        if let Some(status) = &job.objective_status
            && let Some(proof) = &mut result.verification
        {
            proof.objective_status = Some(status.clone());
            proof.objective_revision = job.objective_revision;
        }
        // Only the queue knows which local declaration produced the trace.
        if let Some(trace) = result.proof_trace.as_mut() {
            trace["target"] = json!(job.target);
            if !job.requires.is_empty() {
                trace["requires"] = json!(job.requires);
            }
            trace["subject"] = json!({"root":job.root,"id":job.subject,"revision":job.revision,"version":job.version});
        }
        Ok(result)
    }

    pub(super) fn worker(&self, lane: Lane) {
        let mut idle = None;
        let mut failures = 0;
        loop {
            // Dropping the engine waits for its process tree. Never do that
            // under the project mutex, or while a check owns the engine.
            IdleCompiler::retire_if_due(&mut idle, Instant::now());
            let mut s = self.lock();
            if s.stopping {
                return;
            }
            let picked = s.db.pick(lane);
            if picked.is_ok() {
                failures = 0;
                s.queue_errors.remove(&lane);
            }
            let (mut job, request) = match picked {
                Ok(Some(pair)) => pair,
                Ok(None) => {
                    if let Some(cache) = &idle {
                        let remaining = cache.expires.saturating_duration_since(Instant::now());
                        drop(self.ready.wait_timeout(s, remaining));
                    } else {
                        drop(self.ready.wait(s));
                    }
                    continue;
                }
                Err(e) => {
                    let message = format!("Cannot dequeue {} job: {e:#}", lane.name());
                    if s.queue_errors.get(&lane) != Some(&message) {
                        eprintln!("{message}");
                    }
                    s.queue_errors.insert(lane, message);
                    self.ready.notify_all();
                    failures += 1;
                    if failures >= 3 {
                        drop(self.ready.wait(s));
                        failures = 0;
                    } else {
                        drop(self.ready.wait_timeout(s, Duration::from_millis(250)));
                    }
                    continue;
                }
            };
            let id = job.id.clone();
            let cancel = Arc::new(AtomicBool::new(false));
            s.running.insert(id.clone(), cancel.clone());
            drop(s);
            self.ready.notify_all();
            let start = Instant::now();
            let mut prover = (lane == Lane::Lean)
                .then(|| idle.take().map(|cache| cache.engine).unwrap_or_default());
            let execution = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.execute(&mut job, request, &cancel, prover.as_mut())
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("Worker panicked")));
            let mut s = self.lock();
            let result = s
                .outcome(&job, execution, cancel.load(Ordering::Acquire))
                .unwrap_or_else(|e| {
                    WorkerResult::terminal(Outcome::Failed, Some(format!("{e:#}")))
                });
            if let Err(e) = s.finish(&mut job, result, start) {
                eprintln!("Cannot store job {id}: {e:#}");
            }
            s.running.remove(&id);
            self.ready.notify_all();
            drop(s);
            if let Some(engine) = prover
                && job.status == Phase::Finished
                && job.mode != Some(lean::Mode::Certify)
            {
                idle = Some(IdleCompiler {
                    engine,
                    expires: Instant::now() + LEAN_IDLE,
                });
            }
        }
    }
}

#[test]
fn unrelated_work_cannot_renew_an_idle_compiler() {
    let start = Instant::now();
    let mut idle = Some(IdleCompiler {
        engine: lean::Lean::default(),
        expires: start + LEAN_IDLE,
    });
    for second in 0..LEAN_IDLE.as_secs() {
        IdleCompiler::retire_if_due(&mut idle, start + Duration::from_secs(second));
        assert!(idle.is_some());
    }
    IdleCompiler::retire_if_due(&mut idle, start + LEAN_IDLE);
    assert!(idle.is_none());
}

// Apply the record reader's budget and field pagination to job receipts too.
pub(super) fn render_job(mut job: Job, q: &Query) -> Result<Value> {
    let receipt = q.op == Op::Job;
    if receipt && q.detail && q.field.is_none() {
        let reply = serde_json::to_value(&job)?;
        return Ok(if job.status.active() {
            reading::pending(reply, &job.root, &job.id, job.status, q)
        } else {
            reply
        });
    }
    let mut row = if receipt {
        let mut row = json!({"root":job.root,"id":job.id,"subject":job.subject,
            "revision":job.revision,"version":job.version,"lane":job.lane,
            "status":job.status,"outcome":job.outcome});
        if job.scratch {
            row["scratch"] = true.into();
        }
        row
    } else {
        json!({"root":job.root,"scratch":true,"job":{"id":job.id,"status":job.status},
            "status":job.outcome.map_or_else(||json!("pending"), |v|json!(v))})
    };
    if job.status.active() {
        return Ok(reading::pending(row, &job.root, &job.id, job.status, q));
    }
    let mut result = job.take_result()?.into_wire();
    let job = job.attempt;
    if let Some(v) = job.agent {
        row["agent"] = v.into();
    }
    if let Some(v) = job.title {
        row["title"] = v.into();
    }
    if let Some(v) = job.scope {
        row["scope"] = v.into();
    }
    if let Some(v) = job.witness {
        row["witness"] = v;
    }
    let lean = job.lane == Lane::Lean;
    if lean
        && !q.detail
        && q.field.is_none()
        && let Some(o) = result.as_object_mut()
    {
        o.remove("source");
        o.remove("challenge");
        o.remove("localSource");
    }
    row[if lean { "check" } else { "result" }] = result;
    let mut reply = reading::read(row, q)?;
    if lean
        && receipt
        && let Some(check) = reply.as_object_mut().and_then(|o| o.remove("check"))
    {
        reply["result"] = check;
    }
    Ok(reply)
}

impl Workspace {
    pub(super) fn job_reply(
        &self,
        q: &Query,
        timeout: Option<u64>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value> {
        let id = q.job.as_deref().context("Provide job")?;
        if id.starts_with("publication:") {
            return self.shared.publication_reply(q, id, timeout, cancelled);
        }
        let job = self
            .shared
            .wait(q.root.as_deref(), id, timeout, q.detail, cancelled)?;
        render_job(job, q)
    }
    pub(super) fn cancel(&self, root: Option<&str>, id: &str) -> Result<Value> {
        let s = self.shared.lock();
        if id.starts_with("publication:") {
            let task = s.publication(root, id)?;
            if let Some(answer) = task.answer()? {
                return Ok(answer);
            }
            s.running[id].store(true, Ordering::Release);
            self.shared.ready.notify_all();
            return Ok(json!({"job":id,"cancelling":true}));
        }
        let mut j = s.scoped_job(root, id)?;
        let cancelling = if let Some(flag) = s.running.get(id) {
            flag.store(true, Ordering::Release);
            true
        } else {
            if j.status == Phase::Queued {
                s.db.complete(&mut j, &WorkerResult::terminal(Outcome::Cancelled, None))?;
            }
            false
        };
        self.shared.ready.notify_all();
        let mut reply = serde_json::to_value(j)?;
        if cancelling {
            reply["cancelling"] = true.into();
        }
        Ok(reply)
    }
    pub(super) fn enqueue(
        &self,
        state: &State,
        r: &Record,
        env: &str,
        agent: &str,
        plan: &impl Planned,
    ) -> Result<(String, Phase)> {
        let db = &state.db;
        let Submission {
            scratch,
            pin,
            mode,
            scope,
            timeout_ms,
            compare_to,
        } = plan.submission()?;
        if scratch {
            ensure!(
                !pin && mode != Some(lean::Mode::Certify),
                "Scratch checks cannot pin or certify"
            );
        }
        let lane = if r.kind() == Kind::Program {
            Lane::Program
        } else {
            Lane::Lean
        };
        let objective_version = if scratch {
            None
        } else {
            r.objective_version(pin)
        };
        let acceptance = if let Some(version) = objective_version
            && r.kind() == Kind::Proof
        {
            Some(db.require_accepted_objective(&r.root, version)?)
        } else {
            None
        };
        if !scratch && let Some(key) = state.active_job(r)? {
            ensure!(
                lane == Lane::Lean
                    && key.revision == r.revision
                    && key.environment.as_deref() == Some(env)
                    && key.input_hash.as_deref() == Some(crate::json_digest(plan)?.as_str())
                    && key.objective_version == objective_version,
                "Job {} is already active",
                key.id
            );
            return Ok((key.id.to_owned(), key.status));
        }
        let id = Uuid::new_v4().to_string();
        let submitted = now();
        let scoped = |link: &crate::Link| JobLink {
            root: r.root.clone(),
            link: link.clone(),
        };
        let mut job = Job {
            epoch: Some(self.shared.epoch.clone()),
            input_hash: None,
            result_hash: None,
            attempt: crate::store::Attempt {
                id: id.clone(),
                root: r.root.clone(),
                subject: r.id.clone(),
                revision: r.revision,
                version: r.version,
                title: Some(r.title.clone()),
                agent: Some(agent.into()),
                lane,
                objective_version,
                mode,
                environment: Some(env.into()),
                status: Phase::Queued,
                submitted: Some(submitted.clone()),
                updated: Some(submitted),
                timeout_ms,
                objective_status: acceptance.map(|(status, _)| status.to_owned()),
                objective_revision: acceptance.map(|(_, rev)| rev),
                scoped: scope.is_some(),
                scratch,
                pins: scratch.then(|| r.live_inputs().map(scoped).collect()),
                target: r.target().map(scoped),
                requires: r.refs("requires").map(scoped).collect(),
                starting: None,
                started: None,
                elapsed_ms: None,
                outcome: None,
                scope: None,
                witness: None,
                request: Value::Null,
                result: None,
                extensions: Default::default(),
            },
        };
        if let Some(id) = compare_to {
            let key = db.job(id, true)?;
            ensure!(
                r.kind() == Kind::Proof
                    && r.target().is_some()
                    && key.root == r.root
                    && key.lane == Lane::Lean
                    && key.status == Phase::Finished
                    && key.environment.as_deref() == Some(env)
                    && key.target.as_ref().map(|p| &p.link) == r.target()
                    && key.requires.iter().map(|p| &p.link).eq(r.refs("requires"))
                    && plan.same_inputs(&key.request)?,
                "compareTo requires a finished proof check for the same target revision, assumptions, helpers and Lean environment"
            );
        }
        db.submit(&mut job, plan)?;
        Ok((id, job.status))
    }
}

impl Shared {
    pub(super) fn wait_for<T>(
        &self,
        timeout: Option<u64>,
        cancelled: &dyn Fn() -> bool,
        mut poll: impl FnMut(&State, Duration, bool) -> Result<Option<T>>,
    ) -> Result<T> {
        let start = Instant::now();
        let timeout = Duration::from_millis(timeout.unwrap_or(crate::JOB_WAIT_MS));
        let mut state = self.lock();
        loop {
            ensure!(!cancelled(), "Call cancelled");
            let elapsed = start.elapsed();
            if let Some(reply) = poll(&state, elapsed, state.stopping || elapsed >= timeout)? {
                return Ok(reply);
            }
            let delay = timeout
                .saturating_sub(elapsed)
                .min(Duration::from_millis(250));
            state = self
                .ready
                .wait_timeout(state, delay)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    pub(super) fn wait(
        &self,
        root: Option<&str>,
        id: &str,
        timeout: Option<u64>,
        full: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Job> {
        self.wait_for(timeout, cancelled, |s, elapsed, expired| {
            let job = s.scoped_job(root, id)?;
            if job.status == Phase::Queued
                && elapsed >= Duration::from_secs(2)
                && let Some(error) = s.queue_errors.get(&job.lane)
            {
                anyhow::bail!("Cannot dequeue job {id}: {error}. Check storage before retrying.");
            }
            if expired || !job.status.active() {
                return s.db.receipt(job, full).map(Some);
            }
            Ok(None)
        })
    }
}
