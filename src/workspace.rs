//! Resolve the request at the service boundary. No transport-specific state
//! participates in selecting an investigation or committing a change.
use crate::{
    Workspace, guide, legacy,
    protocol::{self, Op},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

mod query;
mod write;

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
            Op::Import => self.import(&q),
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
            | Op::Check
            | Op::Certify => self.mutate(op, &q),
            Op::Read
            | Op::Export
            | Op::History
            | Op::Jobs
            | Op::Events
            | Op::Context
            | Op::Snapshot
            | Op::Graph
            | Op::Find
            | Op::Search
            | Op::List
            | Op::Library => self.query(op, q),
        }
    }
    fn import(&self, q: &Value) -> Result<Value> {
        let records = legacy::load(&self.shared.project, q["root"].as_str())?;
        let roots: Vec<_> = records
            .iter()
            .filter(|r| r.id == r.root)
            .map(|r| json!({"id":r.id,"title":r.title}))
            .collect();
        if q["preview"] != true {
            let s = self.shared.lock();
            ensure!(!s.stopping, "Workspace closing");
            let tx = s.db.db.unchecked_transaction()?;
            for r in &records {
                s.db.append(r, "imported").context(
                    "Import failed. Check if this root was already imported. No records added.",
                )?;
            }
            tx.commit()?;
            self.shared.ready.notify_all();
        }
        Ok(json!({"investigations":roots,"revisions":records.len(),"preview":q["preview"]==true}))
    }
}
