//! Run jobs without the writer lock, then commit only current results.
use super::{Shared, State, Workspace};
use crate::{
    Kind, Record, experiment, lean,
    model::Graph,
    now,
    protocol::{Op, Query},
    reading,
    store::{Job, JobLink, Lane, Outcome, Phase, Store, WorkerResult},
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
}

impl Planned for crate::plan::Plan<'_> {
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
    fn submission(&self) -> Result<Submission<'_>> {
        Ok(Submission::deserialize(self)?)
    }
}

#[derive(Deserialize, PartialEq)]
struct Comparison<'a> {
    target: Option<&'a str>,
    modules: Option<Vec<&'a str>>,
    definitions: Option<Vec<Dependency<'a>>>,
    helpers: Option<Vec<Dependency<'a>>>,
}

use crate::lean::Dependency;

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
        if !self.running.is_empty() || !self.db.busy()? {
            return Ok(!self.running.is_empty());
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
    fn outcome(&self, job: &Job, result: Result<Value>, cancelled: bool) -> Result<WorkerResult> {
        let key = job;
        let pins = inputs(key)?;
        let ids = pins.iter().map(|pin| pin.0).collect::<Vec<_>>();
        let graph = Graph::new(
            self.db
                .inputs(&key.root, &ids)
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
        let output = result?;
        if key.lane == Lane::Lean {
            #[derive(Deserialize)]
            struct LeanOutput<'a> {
                environment: Option<&'a str>,
            }
            ensure!(
                LeanOutput::deserialize(&output)?.environment == job.environment.as_deref(),
                "Lean project changed before checking"
            );
        }
        let mut result: WorkerResult = serde_json::from_value(output)?;
        if job.lane == Lane::Lean {
            if let Some(status) = &job.objective_status
                && let Some(proof) = &mut result.verification
            {
                proof.objective_status = Some(status.clone());
                proof.objective_revision = job.objective_revision;
            }
            // Only the queue knows which local declaration produced the trace.
            if let Some(trace) = result.proof_trace.as_mut() {
                #[derive(serde::Serialize, Deserialize)]
                struct Trace {
                    edges: Vec<[String; 2]>,
                    inputs: Vec<Value>,
                    complete: bool,
                }
                let mut bound: Trace = serde_json::from_value(trace.take())?;
                for [from, _] in &mut bound.edges {
                    if from.is_empty() {
                        from.clone_from(&job.subject);
                    }
                }
                *trace = serde_json::to_value(bound)?;
                trace["target"] = json!(job.target);
                if !job.requires.is_empty() {
                    trace["requires"] = json!(job.requires);
                }
                trace["subject"] = json!({"root":job.root,"id":job.subject,"revision":job.revision,"version":job.version});
            }
        }
        Ok(result)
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
        request: &Value,
        cancel: &AtomicBool,
        prover: Option<&mut lean::Lean>,
    ) -> Result<Value> {
        ensure!(!cancel.load(Ordering::Acquire), "Job withdrawn");
        let Some(prover) = prover else {
            return experiment::run(&self.project, request, cancel);
        };
        let environment = job
            .environment
            .as_deref()
            .context("Missing queued Lean environment")?
            .to_owned();
        let mut checked =
            prover.check_with_ready(&self.project, request, cancel, Some(&environment), || {
                let s = self.lock();
                ensure!(
                    !s.stopping && !cancel.load(Ordering::Acquire),
                    "Job withdrawn"
                );
                s.db.mark_running(job)?;
                self.ready.notify_all();
                Ok(())
            })?;
        if let Some(prior) = Submission::deserialize(request)?.compare_to {
            let previous = self.lock().db.job(prior, false)?.take_result()?.into_wire();
            checked["delta"] = lean::diagnostic_delta(prior, &previous, &checked);
        }
        Ok(checked)
    }

    pub(super) fn worker(&self, lane: &str) {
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
                s.queue_errors.remove(lane);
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
                    let message = format!("Cannot dequeue {lane} job: {e:#}");
                    if s.queue_errors.get(lane) != Some(&message) {
                        eprintln!("{message}");
                    }
                    s.queue_errors.insert(lane.to_owned(), message);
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
            let mut prover =
                (lane == "lean").then(|| idle.take().map(|cache| cache.engine).unwrap_or_default());
            let execution = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.execute(&mut job, &request, &cancel, prover.as_mut())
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
    let next = job
        .status
        .active()
        .then(|| reading::next_job(&job.root, &job.id, q));
    if receipt && q.detail && q.field.is_none() {
        let mut reply = serde_json::to_value(job)?;
        if let Some(next) = next {
            reply["next"] = next;
        }
        return Ok(reply);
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
    if let Some(next) = next {
        row["next"] = next;
        return Ok(row);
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
        let job = self.wait(q.root.as_deref(), id, timeout, q.detail, cancelled)?;
        render_job(job, q)
    }
    pub(super) fn wait(
        &self,
        root: Option<&str>,
        id: &str,
        timeout: Option<u64>,
        full: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Job> {
        let start = Instant::now();
        let timeout = Duration::from_millis(timeout.unwrap_or(30_000));
        let mut s = self.shared.lock();
        loop {
            ensure!(!cancelled(), "Call cancelled");
            let job = s.scoped_job(root, id)?;
            let key = &job;
            let active = key.status.active();
            if key.status == Phase::Queued
                && start.elapsed() >= Duration::from_secs(2)
                && let Some(error) = s.queue_errors.get(if key.lane == Lane::Lean {
                    "lean"
                } else {
                    "program"
                })
            {
                anyhow::bail!("{error}. Job {id} remains queued. Check storage before retrying.");
            }
            if !active || s.stopping || start.elapsed() >= timeout {
                return s.db.receipt(job, full);
            }
            // Cap each sleep to avoid overflowing the platform's native
            // wait interval for very large caller-supplied timeouts.
            let delay = timeout
                .saturating_sub(start.elapsed())
                .min(Duration::from_millis(250));
            s = self
                .shared
                .ready
                .wait_timeout(s, delay)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
    pub(super) fn cancel(&self, root: Option<&str>, id: &str) -> Result<Value> {
        let s = self.shared.lock();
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
        db: &Store,
        r: &Record,
        env: &str,
        agent: &str,
        plan: &impl Planned,
    ) -> Result<String> {
        let payload = serde_json::to_value(plan)?;
        let req = &payload;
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
        if !scratch
            && let Some(key) = db.latest(r)?
            && key.status.active()
        {
            ensure!(
                lane == Lane::Lean
                    && key.revision == r.revision
                    && key.environment.as_deref() == Some(env)
                    && key.input_hash.as_deref()
                        == Some(crate::digest(serde_json::to_vec(req)?).as_str())
                    && key.objective_version == objective_version,
                "Job {} is already active",
                key.id
            );
            return Ok(key.id.to_owned());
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
                    && Comparison::deserialize(&key.request)? == Comparison::deserialize(req)?,
                "compareTo requires a finished proof check for the same target revision, assumptions, helpers and Lean environment"
            );
        }
        db.submit(&mut job, req)?;
        Ok(id)
    }
}
