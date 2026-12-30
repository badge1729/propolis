//! Run jobs without the writer lock, then commit only current results.
use super::{Shared, State, Workspace};
use crate::{
    Kind, Record, experiment, lean,
    model::Graph,
    now,
    protocol::{Op, Query},
    reading,
    store::{Job, Lane, Phase, Store, job_active, scope_job_links},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[cfg(test)]
mod tests;

// A saved job pins its subject. A scratch job has no subject in the graph,
// so pin its direct inputs instead. Graph::current checks transitive validity.
#[derive(serde::Deserialize)]
struct Input<'a> {
    id: &'a str,
    version: i64,
}

fn inputs<'a>(job: &Job<'a>, raw: &'a Value) -> Result<Vec<Input<'a>>> {
    if job.scratch {
        serde::Deserialize::deserialize(&raw["pins"]).context("Missing scratch inputs")
    } else {
        Ok(vec![Input {
            id: job.subject,
            version: job.version,
        }])
    }
}

impl State {
    // Claiming a job and installing its process flag happen under the same
    // mutex. An active row with no owner means both result writes failed.
    fn reconcile(&self, job: &mut Value) -> Result<()> {
        let key = Job::read(job)?;
        if matches!(key.status, Phase::Running | Phase::Starting)
            && !self.running.contains_key(key.id)
        {
            self.db.finish_job(
                job,
                &json!({"status":"interrupted","error":"Worker exited without storing a result"}),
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
            if job_active(&job["status"]) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn scoped_job(&self, root: Option<&str>, id: &str) -> Result<Value> {
        let mut job = self.db.job_summary(id)?;
        ensure!(
            root.is_none_or(|root| job["root"] == root),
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
            let key = Job::read(&job)?;
            if !inputs(&key, &job)?
                .iter()
                .any(|pin| affected.contains(pin.id))
            {
                continue;
            }
            if let Some(flag) = self.running.get(key.id) {
                flags.push(flag.clone());
            } else {
                self.db
                    .finish_job(&mut job, &json!({"status":"superseded"}))?;
            }
        }
        Ok(flags)
    }

    /// Check the exact subject and its dependencies under the write lock.
    /// An unrelated missing attachment must not invalidate a successful job.
    fn outcome(&self, job: &Value, result: Result<Value>, cancelled: bool) -> Result<Value> {
        let key = Job::read(job)?;
        let pins = inputs(&key, job)?;
        let ids = pins.iter().map(|pin| pin.id).collect::<Vec<_>>();
        let graph = Graph::new(
            self.db
                .inputs(key.root, &ids)
                .context("Checking job inputs")?,
        );
        if !pins.iter().all(|pin| {
            graph
                .current(pin.id)
                .is_ok_and(|r| pin.version == r.version)
        }) {
            return Ok(json!({"status":"superseded"}));
        }
        if cancelled {
            return Ok(json!({"status":"cancelled"}));
        }
        let mut result = result?;
        if key.lane == Lane::Lean {
            ensure!(
                result["environment"] == job["environment"],
                "Lean project changed before checking"
            );
            if job["objectiveStatus"].is_string() && result["verification"].is_object() {
                for key in ["objectiveStatus", "objectiveRevision"] {
                    result["verification"][key] = job[key].clone();
                }
            }
            // Only the queue knows the local theorem's record identity.
            // Bind it before hashing and storing the receipt.
            if let Some(trace) = result.get_mut("proofTrace") {
                trace["target"] = job["target"].clone();
                if let Some(premises) = job.get("requires") {
                    trace["requires"] = premises.clone();
                }
                trace["subject"] = json!({"root":key.root,"id":key.subject,
                    "revision":key.revision,"version":key.version});
                for edge in trace["edges"]
                    .as_array_mut()
                    .context("Invalid proof trace")?
                {
                    if edge[0] == "" {
                        edge[0] = json!(key.subject);
                    }
                }
            }
        }
        Ok(result)
    }

    fn finish(&self, job: &mut Value, mut result: Value, start: Instant) -> Result<()> {
        result["elapsedMs"] = json!(start.elapsed().as_millis());
        if let Err(e) = self.db.finish_job(job, &result) {
            // A small metadata-only failure can still commit when saving a
            // large result failed (for example, an unavailable blob store).
            let fallback = json!({"status":"failed","elapsedMs":result["elapsedMs"],
                "error":format!("Cannot accept worker output: {e:#}")});
            self.db.finish_job(job, &fallback)?;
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
        job: &mut Value,
        request: &Value,
        cancel: &AtomicBool,
        prover: Option<&mut lean::Lean>,
    ) -> Result<Value> {
        ensure!(!cancel.load(Ordering::Acquire), "Job withdrawn");
        let Some(prover) = prover else {
            return experiment::run(&self.project, request, cancel);
        };
        let environment = job["environment"]
            .as_str()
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
        if let Some(prior) = request["compareTo"].as_str() {
            let previous = self.lock().db.job(prior, false)?;
            checked["delta"] = lean::diagnostic_delta(prior, &previous["result"], &checked);
        }
        Ok(checked)
    }

    pub(super) fn worker(&self, lane: &str) {
        let mut idle = None;
        loop {
            // Dropping the engine waits for its process tree. Never do that
            // under the project mutex, or while a check owns the engine.
            IdleCompiler::retire_if_due(&mut idle, Instant::now());
            let mut s = self.lock();
            if s.stopping {
                return;
            }
            let (mut job, request) = match s.db.pick(lane) {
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
                    eprintln!("Cannot dequeue {lane} job: {e:#}");
                    // pick can have recorded an unreadable request as failed.
                    self.ready.notify_all();
                    drop(s);
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
            };
            let Some(id) = job["id"].as_str().map(str::to_owned) else {
                eprintln!("Cannot execute {lane} job without an ID");
                self.ready.notify_all();
                continue;
            };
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
                .unwrap_or_else(|e| json!({"status":"failed","error":format!("{e:#}")}));
            if let Err(e) = s.finish(&mut job, result, start) {
                eprintln!("Cannot store job {id}: {e:#}");
            }
            s.running.remove(&id);
            self.ready.notify_all();
            drop(s);
            if let Some(engine) = prover
                && request["mode"] != "certify"
                && crate::store::Job::read(&job)
                    .is_ok_and(|j| j.status == crate::store::Phase::Finished)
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
pub(super) fn render_job(mut job: Value, q: &Query) -> Result<Value> {
    let receipt = q.op == Op::Job;
    let pending = job_active(&job["status"]);
    if pending {
        job["next"] = reading::next_job(
            job["root"].as_str().context("Missing job root")?,
            job["id"].as_str().context("Missing job ID")?,
            q,
        );
    }
    if receipt && q.detail && q.field.is_none() {
        return Ok(job);
    }
    let mut row = if receipt {
        let mut row = json!({"root":job["root"],"id":job["id"],"subject":job["subject"],
            "revision":job["revision"],"version":job["version"],"lane":job["lane"],
            "status":job["status"],"outcome":job["outcome"]});
        if job["scratch"] == true {
            row["scratch"] = json!(true);
        }
        row
    } else {
        json!({"root":job["root"],"scratch":true,
            "job":{"id":job["id"],"status":job["status"]},
            "status":job["outcome"].as_str().unwrap_or("pending")})
    };
    if pending {
        row["next"] = job["next"].take();
        return Ok(row);
    }
    for field in ["agent", "title", "scope", "witness"] {
        if let Some(value) = job.get_mut(field) {
            row[field] = value.take();
        }
    }
    let lean = job["lane"] == "lean";
    let mut result = job["result"].take();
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
    ) -> Result<Value> {
        let start = Instant::now();
        let timeout = Duration::from_millis(timeout.unwrap_or(30_000));
        let mut s = self.shared.lock();
        loop {
            ensure!(!cancelled(), "Call cancelled");
            let job = s.scoped_job(root, id)?;
            let active = job_active(&job["status"]);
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
        if let Some(flag) = s.running.get(id) {
            flag.store(true, Ordering::Release);
            j["cancelling"] = json!(true);
        } else if j["status"] == "queued" {
            s.db.finish_job(&mut j, &json!({"status":"cancelled"}))?;
        }
        self.shared.ready.notify_all();
        Ok(j)
    }
    pub(super) fn enqueue(
        &self,
        db: &Store,
        r: &Record,
        env: &str,
        agent: &str,
        req: &Value,
    ) -> Result<String> {
        let scratch = req["scratch"] == true;
        if scratch {
            ensure!(
                req["pin"] != true && req["mode"] != "certify",
                "Scratch checks cannot pin or certify"
            );
        }
        let lane = if r.kind == Kind::Program {
            Lane::Program
        } else {
            Lane::Lean
        };
        let objective_version = if scratch {
            None
        } else if r.kind == Kind::Proof {
            r.objective_target().map(|l| l.version)
        } else if r.kind == Kind::Problem && req["pin"] == true {
            Some(r.version)
        } else {
            None
        };
        let acceptance = if let Some(version) = objective_version
            && r.kind == Kind::Proof
        {
            Some(db.require_accepted_objective(&r.root, version)?)
        } else {
            None
        };
        if !scratch
            && let Some(job) = db.latest(r)?
            && job_active(&job["status"])
        {
            ensure!(
                lane == Lane::Lean
                    && job["revision"] == r.revision
                    && job["environment"] == env
                    && job["inputHash"] == crate::digest(serde_json::to_vec(req)?)
                    && job["objectiveVersion"] == json!(objective_version),
                "Job {} is already active",
                job["id"]
            );
            return Ok(job["id"].as_str().context("Bad job id")?.to_owned());
        }
        let id = Uuid::new_v4().to_string();
        let submitted = now();
        let mut job = json!({
            "id":id, "root":r.root, "subject":r.id, "revision":r.revision,
            "version":r.version, "title":r.title, "agent":agent, "lane":lane,
            "objectiveVersion":objective_version, "mode":req["mode"], "epoch":self.shared.epoch,
            "environment":env, "status":Phase::Queued, "submitted":submitted, "updated":submitted,
            "timeoutMs":req["timeoutMs"]
        });
        if let Some((status, revision)) = acceptance {
            job["objectiveStatus"] = json!(status);
            job["objectiveRevision"] = json!(revision);
        }
        if req["scope"].is_string() {
            job["scoped"] = json!(true);
        }
        if scratch {
            job["scratch"] = json!(true);
            job["pins"] = json!(r.live_inputs().collect::<Vec<_>>());
        }
        if r.kind == Kind::Proof {
            job["target"] = json!(r.target());
            let premises = r.refs("requires").collect::<Vec<_>>();
            if !premises.is_empty() {
                job["requires"] = json!(premises);
            }
        }
        if let Some(id) = req["compareTo"].as_str() {
            scope_job_links(&mut job, &r.root)?;
            let prior = db.job(id, true)?;
            ensure!(
                job["target"].is_object()
                    && prior["root"] == r.root
                    && prior["lane"] == "lean"
                    && prior["status"] == "finished"
                    && prior["environment"] == env
                    && prior["target"] == job["target"]
                    && prior["requires"] == job["requires"]
                    && ["target", "modules", "definitions", "helpers"]
                        .iter()
                        .all(|key| prior["request"][*key] == req[*key]),
                "compareTo requires a finished proof check for the same target revision, assumptions, helpers and Lean environment"
            );
        }
        db.submit(&mut job, req)?;
        Ok(id)
    }
}
