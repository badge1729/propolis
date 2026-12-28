use crate::{Record, experiment, lean, model::Graph, now, store::Store};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use uuid::Uuid;

#[cfg(test)]
mod tests;

pub(crate) struct State {
    pub db: Store,
    pub stopping: bool,
    running: HashMap<String, Arc<AtomicBool>>,
}
pub(crate) struct Shared {
    pub project: PathBuf,
    pub epoch: String,
    inner: Mutex<State>,
    pub ready: Condvar,
}
/// One project database and its workers. Share this handle between clients
/// with an `Arc`. Dropping the last owner shuts down outstanding work.
pub struct Workspace {
    pub(crate) shared: Arc<Shared>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

pub(crate) fn active(status: &Value) -> bool {
    matches!(status.as_str(), Some("running" | "starting" | "queued"))
}

fn current(graph: &Graph, job: &Value) -> Result<bool> {
    let subject = job["subject"].as_str().context("Missing job subject")?;
    Ok(graph
        .current(subject)
        .is_ok_and(|r| job["version"] == r.version))
}

impl State {
    /// Withdraw queued work in the editing transaction. Signal active
    /// processes only after the corresponding changes have committed.
    pub fn withdraw(&self, root: &str, graph: &Graph) -> Result<Vec<Arc<AtomicBool>>> {
        let mut flags = Vec::new();
        for mut job in self.db.job_metadata(
            "root=?1 AND status IN ('queued','running','starting')",
            [root],
        )? {
            if current(graph, &job)? {
                continue;
            }
            let id = job["id"].as_str().context("Missing job ID")?;
            if let Some(flag) = self.running.get(id) {
                flags.push(flag.clone());
            } else {
                self.db.update_in_transaction(
                    &mut job,
                    "superseded",
                    Some(&json!({"status":"superseded"})),
                )?;
            }
        }
        Ok(flags)
    }

    /// Check the exact subject and its dependencies under the write lock.
    /// An unrelated missing attachment must not invalidate a successful job.
    fn outcome(&self, job: &Value, result: Result<Value>, cancelled: bool) -> Result<Value> {
        let root = job["root"].as_str().context("Missing job root")?;
        let subject = job["subject"].as_str().context("Missing job subject")?;
        let graph = Graph::new(
            self.db
                .focused(root, subject)
                .context("Checking job inputs")?,
        );
        if !current(&graph, job)? {
            return Ok(json!({"status":"superseded"}));
        }
        if cancelled {
            return Ok(json!({"status":"cancelled"}));
        }
        let result = result?;
        ensure!(result["status"].is_string(), "Missing worker outcome");
        if job["lane"] == "lean" {
            ensure!(
                result["environment"] == job["environment"],
                "Lean project changed before checking"
            );
        }
        Ok(result)
    }

    fn finish(&self, job: &mut Value, mut result: Value, start: Instant) -> Result<()> {
        result["elapsedMs"] = json!(start.elapsed().as_millis());
        let status = result["status"]
            .as_str()
            .filter(|s| matches!(*s, "failed" | "cancelled" | "superseded"))
            .unwrap_or("finished");
        if let Err(e) = self.db.update_job(job, status, Some(&result)) {
            // A small metadata-only failure can still commit when saving a
            // large result failed (for example, an unavailable blob store).
            let fallback = json!({"status":"failed","elapsedMs":result["elapsedMs"],
                "error":format!("Cannot store worker output: {e:#}")});
            self.db.update_job(job, "failed", Some(&fallback))?;
        }
        Ok(())
    }

    fn stop(&mut self) -> Result<()> {
        self.stopping = true;
        for flag in self.running.values() {
            flag.store(true, Ordering::Release);
        }
        let tx = self.db.db.unchecked_transaction()?;
        for mut job in self.db.job_metadata("status='queued'", [])? {
            self.db.update_in_transaction(
                &mut job,
                "cancelled",
                Some(&json!({"status":"cancelled"})),
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

impl Shared {
    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn execute(
        &self,
        job: &mut Value,
        request: &Value,
        cancel: &AtomicBool,
        prover: Option<&mut lean::Lean>,
    ) -> Result<Value> {
        ensure!(!cancel.load(Ordering::Acquire), "Job withdrawn");
        ensure!(
            job["inputHash"] == crate::digest(serde_json::to_vec(request)?),
            "Queued request does not match its input hash"
        );
        let Some(prover) = prover else {
            return experiment::run(&self.project, request, cancel);
        };
        ensure!(
            job["environment"] == lean::fingerprint(&self.project)?,
            "Lean project changed while queued"
        );
        prover.check_with_ready(&self.project, request, cancel, || {
            let s = self.lock();
            ensure!(
                !s.stopping && !cancel.load(Ordering::Acquire),
                "Job withdrawn"
            );
            s.db.update_job(job, "running", None)?;
            self.ready.notify_all();
            Ok(())
        })
    }

    fn worker(&self, lane: &str) {
        let mut prover = (lane == "lean").then(lean::Lean::default);
        loop {
            let mut s = self.lock();
            if s.stopping {
                return;
            }
            let (mut job, request) = match s.db.pick(lane) {
                Ok(Some(pair)) => pair,
                Ok(None) => {
                    drop(self.ready.wait(s));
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
        }
    }
}

impl Workspace {
    /// Open an existing project directory. With `memory` enabled, revisions
    /// and jobs live only in this handle. External processes can still write files.
    ///
    /// # Errors
    ///
    /// Fails if the directory is missing, another writer owns the database,
    /// schema recovery fails or a worker thread cannot start.
    pub fn open(project: &std::path::Path, memory: bool) -> Result<Self> {
        let project = std::path::absolute(project)?;
        ensure!(project.is_dir(), "Project directory does not exist");
        let db = Store::open(&project, memory)?;
        let shared = Arc::new(Shared {
            project,
            epoch: Uuid::new_v4().to_string(),
            ready: Condvar::new(),
            inner: Mutex::new(State {
                db,
                stopping: false,
                running: HashMap::new(),
            }),
        });
        let mut workspace = Self {
            shared,
            workers: Mutex::new(vec![]),
        };
        for lane in ["lean", "program", "program"] {
            let shared = workspace.shared.clone();
            let thread = thread::Builder::new()
                .name(lane.into())
                .spawn(move || shared.worker(lane))?;
            workspace
                .workers
                .get_mut()
                .unwrap_or_else(|e| e.into_inner())
                .push(thread);
        }
        Ok(workspace)
    }
    /// Returns true while work is queued or running, or the queue cannot be inspected.
    pub fn busy(&self) -> bool {
        self.shared
            .lock()
            .db
            .db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM jobs WHERE status IN ('starting','running','queued'))",
                [],
                |row| row.get(0),
            )
            .unwrap_or(true)
    }
    /// Stop accepting work, cancel pending jobs and join the workers.
    pub fn shutdown(&self) {
        if let Err(e) = self.shared.lock().stop() {
            eprintln!("Cannot persist shutdown cancellations: {e:#}");
        }
        self.shared.ready.notify_all();
        let mut workers = self.workers.lock().unwrap_or_else(|e| e.into_inner());
        for worker in workers.drain(..) {
            if worker.join().is_err() {
                eprintln!("Workspace worker stopped unexpectedly");
            }
        }
    }
    pub(crate) fn wait(&self, id: &str, timeout: Option<u64>, full: bool) -> Result<Value> {
        let start = Instant::now();
        let timeout = timeout.map(Duration::from_millis);
        let mut s = self.shared.lock();
        loop {
            let job = s.db.job(id, false)?;
            // A second write failure while saving an error can leave a
            // running row without a worker. Never wait forever for it.
            ensure!(
                !matches!(job["status"].as_str(), Some("running" | "starting"))
                    || s.running.contains_key(id),
                "Worker for {id} exited without storing a result"
            );
            if !active(&job["status"])
                || s.stopping
                || timeout.is_some_and(|limit| start.elapsed() >= limit)
            {
                return if full { s.db.job(id, true) } else { Ok(job) };
            }
            // Cap each sleep to avoid overflowing the platform's native
            // wait interval for very large caller-supplied timeouts.
            let delay = timeout
                .unwrap_or(Duration::MAX)
                .saturating_sub(start.elapsed())
                .min(Duration::from_secs(30));
            s = self
                .shared
                .ready
                .wait_timeout(s, delay)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
    pub(crate) fn cancel(&self, id: &str) -> Result<Value> {
        let s = self.shared.lock();
        let mut j = s.db.job(id, false)?;
        if let Some(flag) = s.running.get(id) {
            flag.store(true, Ordering::Release);
            j["cancelling"] = json!(true);
        } else if j["status"] == "queued" {
            s.db.update_job(&mut j, "cancelled", Some(&json!({"status":"cancelled"})))?;
        }
        self.shared.ready.notify_all();
        Ok(j)
    }
    pub(crate) fn enqueue(
        &self,
        db: &Store,
        r: &Record,
        env: &str,
        agent: &str,
        req: &Value,
    ) -> Result<String> {
        let lane = if r.kind == "experiment" {
            "program"
        } else {
            "lean"
        };
        let objective_version = if r.kind == "proof" && r.refs("requires").next().is_none() {
            r.target().filter(|l| l.id == r.root).map(|l| l.version)
        } else if r.kind == "problem" && req["pin"] == true {
            Some(r.version)
        } else {
            None
        };
        let input_hash = crate::digest(serde_json::to_vec(req)?);
        if let Some(job) = db.latest(r)?
            && active(&job["status"])
        {
            ensure!(
                lane == "lean"
                    && job["environment"] == env
                    && job["inputHash"] == input_hash
                    && job["objectiveVersion"] == json!(objective_version),
                "Job {} is already active",
                job["id"]
            );
            return Ok(job["id"].as_str().context("Bad job id")?.to_owned());
        }
        let id = Uuid::new_v4().to_string();
        let submitted = now();
        let job = json!({
            "id":id, "root":r.root, "subject":r.id, "revision":r.revision,
            "version":r.version, "title":r.title, "agent":agent, "lane":lane,
            "objectiveVersion":objective_version, "mode":req["mode"], "epoch":self.shared.epoch,
            "environment":env, "status":"queued", "submitted":submitted, "updated":submitted,
            "timeoutMs":req["timeoutMs"], "inputHash":input_hash
        });
        db.submit(&job, req)?;
        Ok(id)
    }
}
impl Drop for Workspace {
    fn drop(&mut self) {
        self.shutdown()
    }
}
