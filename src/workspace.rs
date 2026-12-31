//! Resolve the request at the service boundary. No transport-specific state
//! participates in selecting an investigation or committing a change.
use crate::{
    protocol::{self, Command, Op},
    store::Store,
};
use anyhow::{Result, ensure};
use serde_json::Value;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};
use uuid::Uuid;

mod certify;
pub(crate) use certify::{Certificate, ReplayFailure};
mod finalize;
mod jobs;
mod query;
mod write;

struct State {
    db: Store,
    stopping: bool,
    running: HashMap<String, Arc<AtomicBool>>,
    queue_errors: HashMap<String, String>,
}
struct Shared {
    project: PathBuf,
    epoch: String,
    observations: crate::lean::Observations,
    inner: Mutex<State>,
    ready: Condvar,
}

/// One project database and its workers. Share this handle between clients
/// with an `Arc`. Dropping the last owner shuts down outstanding work.
pub struct Workspace {
    shared: Arc<Shared>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl State {
    fn stop(&mut self) -> Result<()> {
        self.stopping = true;
        for flag in self.running.values() {
            flag.store(true, Ordering::Release);
        }
        self.db.cancel_queued()
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.shutdown()
    }
}

fn select_root(roots: &[String], root: Option<&str>) -> Result<String> {
    if let Some(id) = root {
        ensure!(
            roots.iter().any(|r| r == id),
            "Unknown investigation. Use list."
        );
        return Ok(id.into());
    }
    let [root] = roots else {
        anyhow::bail!("Select an investigation with root, using list");
    };
    Ok(root.clone())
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
            observations: Default::default(),
            epoch: Uuid::new_v4().to_string(),
            ready: Condvar::new(),
            inner: Mutex::new(State {
                db,
                stopping: false,
                running: HashMap::new(),
                queue_errors: HashMap::new(),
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
        self.shared.lock().busy().unwrap_or(true)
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

    /// Apply one JSON request. An empty object resumes the project.
    ///
    /// A write and its optional job commit together. Once queued, a job can
    /// outlive this call, including a timeout while waiting for its result.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed requests, ambiguous investigations,
    /// stale revisions, unavailable dependencies or storage failures.
    pub fn handle(&self, request: Value) -> Result<Value> {
        self.handle_observed(request, || false)
    }

    // Disconnecting abandons a wait. Only an explicit cancellation can stop a durable job.
    pub(crate) fn handle_observed(
        &self,
        request: Value,
        cancelled: impl Fn() -> bool,
    ) -> Result<Value> {
        match protocol::decode(request)? {
            Command::Answer(value) => Ok(value),
            Command::Query(query) => self.query(query, &cancelled),
            Command::Open {
                agent,
                seed,
                distinct,
                mut resume,
            } => {
                let root = self.open_objective(&agent, &seed, distinct)?;
                if resume.op == Op::Read {
                    resume.id = Some(root.clone());
                }
                resume.root = Some(root);
                self.query(resume, &cancelled)
            }
            Command::Change(change) => self.mutate(*change, &cancelled),
            Command::Wait { query, timeout } => self.job_reply(&query, timeout, &cancelled),
            Command::Cancel { root, job } => self.cancel(root.as_deref(), &job),
        }
    }
}
