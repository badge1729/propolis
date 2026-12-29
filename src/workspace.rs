//! Resolve the request at the service boundary. No transport-specific state
//! participates in selecting an investigation or committing a change.
use crate::{
    guide,
    protocol::{self, Op},
    store::Store,
};
use anyhow::{Context, Result, ensure};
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

mod jobs;
mod query;
mod write;

struct State {
    db: Store,
    stopping: bool,
    running: HashMap<String, Arc<AtomicBool>>,
}
struct Shared {
    project: PathBuf,
    epoch: String,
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

fn required<'a>(q: &'a Value, key: &str) -> Result<&'a str> {
    q[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .with_context(|| format!("Provide {key}"))
}

fn select_root(roots: &[String], q: &Value) -> Result<String> {
    if let Some(id) = q["root"].as_str() {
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
        self.shared.lock().db.busy().unwrap_or(true)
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
    pub fn handle(&self, mut q: Value) -> Result<Value> {
        let op = protocol::normalize(&mut q)?;
        match op {
            Op::Guide => Ok(guide()),
            Op::Schema => protocol::describe(&q),
            Op::Open => {
                if q.get("objective").is_some() {
                    q["root"] = self.open_objective(&q)?.into();
                }
                q["op"] = "context".into();
                self.query(Op::Context, q)
            }
            Op::Job => {
                let timeout = if q["wait"] == true {
                    q["waitMs"].as_u64()
                } else {
                    Some(0)
                };
                self.wait(required(&q, "job")?, timeout, q["detail"] == true)
            }
            Op::Cancel => self.cancel(required(&q, "job")?),
            Op::Start
            | Op::Create
            | Op::Write
            | Op::Edit
            | Op::Restore
            | Op::Discharge
            | Op::Run
            | Op::Check => self.mutate(op, &q),
            Op::Read
            | Op::Export
            | Op::History
            | Op::Jobs
            | Op::Events
            | Op::Context
            | Op::Snapshot
            | Op::Graph
            | Op::Search
            | Op::List
            | Op::Library => self.query(op, q),
        }
    }
}
