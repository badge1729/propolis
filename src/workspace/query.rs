//! Workspace queries collect a consistent snapshot under the database lock.
//! Filesystem search, response rendering and long waits happen outside it.
use super::{required, select_root};
use crate::{
    Workspace, lean,
    model::{self, Graph, require_revision},
    protocol::Op,
    reading,
    store::Store,
    views,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

impl Workspace {
    pub(super) fn query(&self, op: Op, mut q: Value) -> Result<Value> {
        let shared = &self.shared;
        let env = match op {
            Op::Export => lean::fingerprint(&shared.project)?,
            Op::Snapshot | Op::Context | Op::Graph | Op::Find | Op::Search | Op::Library => {
                lean::fingerprint(&shared.project).unwrap_or_default()
            }
            _ => String::new(),
        };
        let state = shared.lock();
        ensure!(!state.stopping, "Workspace closing");
        let db = &state.db;
        let roots = db.root_ids()?;
        if op == Op::List || (op == Op::Context && q.get("root").is_none() && roots.len() != 1) {
            let catalog = db.heads(None, true)?;
            drop(state);
            return reading::list(&catalog, &q);
        }
        if op == Op::Library {
            let mut rows = vec![];
            for root in roots {
                let graph = Graph::new(db.heads(Some(&root), false)?);
                rows.extend(graph.enrich(db, &shared.epoch, &env)?);
            }
            drop(state);
            q["root"] = json!("");
            return views::query(&shared.project, &q, &rows, &[]);
        }
        let root =
            if matches!(op, Op::Find | Op::Search) && roots.is_empty() && q.get("root").is_none() {
                String::new()
            } else {
                select_root(&roots, &q)?
            };
        match op {
            Op::Read => {
                drop(state);
                self.read(&root, &q)
            }
            Op::Events => {
                drop(state);
                self.events(&root, &q)
            }
            Op::History => db.history(&root, &q),
            Op::Jobs => db.jobs(&root, &q),
            Op::Export => db.export(&root, &q, &shared.epoch, &env),
            _ => {
                let graph = Graph::new(db.heads(Some(&root), false)?);
                let rows = graph.enrich(db, &shared.epoch, &env)?;
                let events = if matches!(op, Op::Context | Op::Snapshot) {
                    db.events(&root, None, 40)?
                } else {
                    vec![]
                };
                drop(state);
                q["root"] = json!(root);
                views::query(&shared.project, &q, &rows, &events)
            }
        }
    }

    fn events(&self, root: &str, q: &Value) -> Result<Value> {
        let start = Instant::now();
        let timeout = Duration::from_millis(q["waitMs"].as_u64().unwrap_or(0).min(60000));
        let since = q["since"].as_i64().unwrap_or(0);
        let mut s = self.shared.lock();
        loop {
            let events = s.db.events(
                root,
                Some(since),
                q["limit"].as_i64().unwrap_or(50).clamp(1, 250),
            )?;
            if !events.is_empty() || s.stopping || start.elapsed() >= timeout {
                let cursor = events
                    .last()
                    .and_then(|v| v["seq"].as_i64())
                    .unwrap_or(since);
                return Ok(json!({"root":root,"events":events,"cursor":cursor}));
            }
            s = self
                .shared
                .ready
                .wait_timeout(s, timeout.saturating_sub(start.elapsed()))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
    fn read(&self, root: &str, q: &Value) -> Result<Value> {
        let id = required(q, "id")?;
        let mut env = None;
        // Recheck the head after fingerprinting outside the service lock.
        let mut row = loop {
            let state = self.shared.lock();
            let db = &state.db;
            let graph = Graph::new(db.focused(root, id)?);
            let record = graph.get(id)?;
            if let Some(rev) = q["revision"].as_i64()
                && rev != record.revision
            {
                break db.historical(root, id, rev, q["job"].as_str())?;
            }
            if env.is_none() && record.is_lean() {
                drop(state);
                env = Some(lean::fingerprint(&self.shared.project).unwrap_or_default());
                continue;
            }
            let current = graph.row(
                db,
                &self.shared.epoch,
                env.as_deref().unwrap_or_default(),
                id,
            )?;
            if let Some(job) = q["job"].as_str()
                && current["job"]["id"] != job
            {
                break db.historical(root, id, record.revision, Some(job))?;
            }
            break current;
        };
        model::present_kind(&mut row);
        reading::read(row, q)
    }
}

impl Store {
    fn jobs(&self, root: &str, q: &Value) -> Result<Value> {
        let jobs = self.job_metadata(
            "root=?1 AND (?2 IS NULL OR subject=?2)
             ORDER BY rowid DESC LIMIT ?3 OFFSET ?4",
            rusqlite::params![
                root,
                q["id"].as_str(),
                q["limit"].as_i64().unwrap_or(30).min(250),
                q["offset"].as_i64().unwrap_or(0)
            ],
        )?;
        Ok(json!({"root":root,"jobs":jobs}))
    }

    fn history(&self, root: &str, q: &Value) -> Result<Value> {
        let id = required(q, "id")?;
        let total: i64 = self
            .db
            .query_row(
                "SELECT revision FROM heads WHERE root=?1 AND id=?2",
                [root, id],
                |row| row.get(0),
            )
            .with_context(|| format!("Unknown record {id} in this investigation"))?;
        let end = total - q["offset"].as_i64().unwrap_or(0).min(total);
        let limit = q["limit"].as_i64().unwrap_or(20).min(100);
        let mut history = vec![];
        for rev in (1..=end).rev().take(limit as usize) {
            let h = self.record(root, id, rev)?;
            history.push(json!({
                "revision":rev, "version":h.version, "agent":h.agent,
                "title":h.title, "updated":h.updated
            }));
        }
        Ok(json!({"root":root,"id":id,"total":total,"history":history}))
    }

    // A continuation may arrive after a concurrent edit. Recover the matching
    // output or source, without projecting a past proof verdict onto the head.
    fn historical(&self, root: &str, id: &str, rev: i64, job: Option<&str>) -> Result<Value> {
        let record = self.record(root, id, rev)?;
        let mut row = serde_json::to_value(&record)?;
        row["status"] = json!("historical");
        let mut job = match job {
            Some(id) => self.job(id, false)?,
            None => match self.latest(&record)? {
                Some(meta) => self.job(required(&meta, "id")?, false)?,
                None => return Ok(row),
            },
        };
        ensure!(
            job["root"] == root && job["subject"] == id && job["version"] == record.version,
            "Job does not belong to this record version"
        );
        if let Some(mut result) = job.as_object_mut().and_then(|m| m.remove("result")) {
            row["job"] = job;
            if record.kind == "experiment" {
                row["result"] = result;
            } else if result["source"].is_string() {
                row["check"] = json!({"status":"historical","source":result["source"].take()});
            }
        }
        Ok(row)
    }

    fn export(&self, root: &str, q: &Value, epoch: &str, env: &str) -> Result<Value> {
        let id = required(q, "id")?;
        let graph = Graph::new(self.focused(root, id)?);
        let record = graph.current(id)?;
        require_revision(q, record)?;
        let row = graph.row(self, epoch, env, id)?;
        let check = &row["check"];
        let receipt = &check["verification"];
        ensure!(
            record.kind == "proof"
                && matches!(
                    row["status"].as_str(),
                    Some("replayed" | "refuted" | "conditional")
                )
                && receipt["freshReplay"] == true,
            "Run certify on this proof revision before export"
        );
        ensure!(
            receipt["environment"] == env
                && receipt["sourceHash"] == crate::digest(required(check, "source")?),
            "Verification mismatch. Certify again."
        );
        Ok(json!({
            "root":root, "id":id, "revision":record.revision, "version":record.version,
            "status":row["status"], "source":check["source"], "verification":receipt,
            "links":record.links, "inputs":check["reused"]
        }))
    }
}
