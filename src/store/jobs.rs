//! Durable job requests, indexed metadata and results.
use super::{Store, digest};
use crate::{Record, now};
use anyhow::{Context, Result, ensure};
use rusqlite::{OptionalExtension, Row, params};
use serde::Deserialize;
use serde_json::{Value, json};

// Read identity before a mutation. Damaged metadata must not panic during
// startup recovery or redirect a completion to another job.
#[derive(Deserialize)]
struct Identity<'a> {
    id: &'a str,
    root: &'a str,
    subject: &'a str,
    lane: &'a str,
    revision: i64,
    version: i64,
}

const JOB_COLUMNS: &str = "id,root,subject,version,lane,status,metadata";

// The scheduler uses the indexed columns, while readers use JSON. A
// disagreement can leave a waiter expecting a job that will never run.
fn decode_job(row: &Row<'_>) -> Result<(Value, Option<Value>)> {
    let id = row.get_ref("id")?.as_str()?;
    let mut value: Value = serde_json::from_str(row.get_ref("metadata")?.as_str()?)?;
    let key = Identity::deserialize(&value).context("Malformed job metadata")?;
    ensure!(
        key.id == id
            && key.root == row.get_ref("root")?.as_str()?
            && key.subject == row.get_ref("subject")?.as_str()?
            && key.version == row.get::<_, i64>("version")?
            && key.lane == row.get_ref("lane")?.as_str()?
            && value["status"] == row.get_ref("status")?.as_str()?,
        "Job metadata mismatch for {id}"
    );
    // Keep the optional storage checksum out of replies and job events.
    let checksum = value.as_object_mut().and_then(|v| v.remove("resultHash"));
    Ok((value, checksum))
}

// Large payloads already carry their digest in the object key. unpack()
// verifies the bytes of the object when reading it.
fn payload_hash(payload: &str) -> String {
    match payload.strip_prefix('#') {
        Some(hash) => hash.to_owned(),
        None => digest(payload.as_bytes()),
    }
}

impl Store {
    pub fn job_metadata(
        &self,
        filter: &'static str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<Value>> {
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

    pub(super) fn interrupt_pending_jobs(&self) -> Result<()> {
        // Copy metadata before changing the rows. Never read the request
        // body, restart a program or relaunch Lean during recovery.
        let pending = self.job_metadata(
            "status IN ('queued','starting','running') ORDER BY rowid",
            [],
        )?;
        let result = json!({
            "status":"interrupted", "error":"Service interrupted before completion.",
        });
        for mut job in pending {
            self.update_in_transaction(&mut job, "interrupted", Some(&result))?;
        }
        Ok(())
    }

    pub fn job(&self, id: &str, full: bool) -> Result<Value> {
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT {JOB_COLUMNS},request,result FROM jobs WHERE id=?1"
        ))?;
        let mut rows = stmt.query([id])?;
        let row = rows.next()?.context("Unknown job")?;
        let (mut job, checksum) = decode_job(row)?;
        if full {
            let request = row.get_ref("request")?.as_str()?;
            if let Some(expected) = job.get("inputHash") {
                ensure!(
                    *expected == payload_hash(request),
                    "Job input hash mismatch"
                );
            }
            job["request"] = self.unpack(request)?;
        }
        let result: Option<String> = row.get("result")?;
        if let Some(expected) = checksum {
            let data = result.as_deref().context("Missing job result")?;
            ensure!(
                expected == payload_hash(data),
                "Job result hash mismatch for {id}"
            );
        }
        if let Some(data) = result {
            let result: Value = self.unpack(&data)?;
            ensure!(
                result["status"].is_string()
                    && job.get("outcome").is_none_or(|v| *v == result["status"]),
                "Job outcome mismatch for {id}"
            );
            job["result"] = result;
        }
        Ok(job)
    }

    pub fn latest(&self, r: &Record) -> Result<Option<Value>> {
        let mut st = self.db.prepare_cached(&format!(
            "SELECT {JOB_COLUMNS} FROM jobs WHERE root=?1 AND subject=?2 AND version=?3
             ORDER BY rowid DESC LIMIT 1",
        ))?;
        let mut rows = st.query(params![r.root, r.id, r.version])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        Ok(Some(decode_job(row)?.0))
    }

    /// Development checks or cancelled attempts do not erase a successful
    /// certificate for the same mathematical version in this service epoch.
    pub fn certificate(&self, r: &Record, epoch: &str, env: &str) -> Result<Option<Value>> {
        let mut st = self.db.prepare_cached(
            "SELECT id FROM jobs
             WHERE root=?1 AND subject=?2 AND version=?3 AND lane='lean'
               AND status='finished' AND result IS NOT NULL
               AND json_extract(metadata,'$.mode')='certify'
               AND json_extract(metadata,'$.outcome')='checked'
               AND json_extract(metadata,'$.epoch')=?4
               AND json_extract(metadata,'$.environment')=?5
             ORDER BY rowid DESC LIMIT 1",
        )?;
        let id: Option<String> = st
            .query_row(params![r.root, r.id, r.version, epoch, env], |row| {
                row.get(0)
            })
            .optional()?;
        id.map(|id| self.job(&id, true)).transpose()
    }

    pub fn submit(&self, job: &Value, req: &Value) -> Result<()> {
        let key = Identity::deserialize(job).context("Malformed job metadata")?;
        ensure!(job["status"] == "queued", "Expected a queued job");
        self.atomic(|| {
            self.db.execute(
                "INSERT INTO jobs(id,root,subject,version,lane,status,metadata,request,result)
                 VALUES(?1,?2,?3,?4,?5,'queued',?6,?7,NULL)",
                params![
                    key.id,
                    key.root,
                    key.subject,
                    key.version,
                    key.lane,
                    job.to_string(),
                    self.packed(req)?
                ],
            )?;
            self.job_event(&key, job)
        })
    }

    fn job_event(&self, key: &Identity<'_>, job: &Value) -> Result<()> {
        self.event(
            key.root,
            key.subject,
            key.revision,
            json!({
                "agent":job["agent"], "kind":"job", "job":key.id, "status":job["status"],
                "title":job["title"], "updated":job["updated"],
            }),
        )
    }

    pub fn update_job(&self, job: &mut Value, status: &str, result: Option<&Value>) -> Result<()> {
        let mut updated = job.clone();
        self.atomic(|| self.update_in_transaction(&mut updated, status, result))?;
        *job = updated;
        Ok(())
    }

    pub fn update_in_transaction(
        &self,
        job: &mut Value,
        status: &str,
        result: Option<&Value>,
    ) -> Result<()> {
        ensure!(job.is_object(), "Malformed job metadata");
        job["status"] = json!(status);
        job["updated"] = json!(now());
        if status == "starting" {
            job["starting"] = job["updated"].clone();
        }
        if status == "running" {
            job["started"] = job["updated"].clone();
        }
        if let Some(r) = result {
            job["outcome"] = r["status"].clone();
            job["elapsedMs"] = r["elapsedMs"].clone();
        }
        let payload = result.map(|v| self.packed(v)).transpose()?;
        let metadata = if let Some(data) = &payload {
            let mut stored = job.clone();
            stored["resultHash"] = json!(payload_hash(data));
            stored.to_string()
        } else {
            job.to_string()
        };
        let key = Identity::deserialize(&*job).context("Malformed job metadata")?;
        let updated = self.db.execute(
            "UPDATE jobs SET status=?1, metadata=?2, result=?3
             WHERE id=?4 AND root=?5 AND subject=?6 AND version=?7 AND lane=?8
               AND json_extract(metadata,'$.revision')=?9",
            params![
                status,
                metadata,
                payload,
                key.id,
                key.root,
                key.subject,
                key.version,
                key.lane,
                key.revision,
            ],
        )?;
        ensure!(updated == 1, "Unknown or inconsistent job {}", key.id);
        if let Some(version) = job["objectiveVersion"].as_i64()
            && result.is_some_and(|r| matches!(r["status"].as_str(), Some("checked" | "valid")))
        {
            self.seal(key.root, version)?;
        }
        self.job_event(&key, job)
    }

    pub fn pick(&self, lane: &str) -> Result<Option<(Value, Value)>> {
        let (mut job, payload) = {
            let mut stmt = self.db.prepare_cached(&format!(
                "SELECT {JOB_COLUMNS},request FROM jobs
                 WHERE lane=?1 AND status='queued' ORDER BY rowid LIMIT 1"
            ))?;
            let mut rows = stmt.query([lane])?;
            let Some(row) = rows.next()? else {
                return Ok(None);
            };
            (decode_job(row)?.0, row.get::<_, String>("request")?)
        };
        // The worker checks the input hash outside the service lock.
        let request = match self.unpack(&payload) {
            Ok(req) => req,
            Err(err) => {
                let result = json!({"status":"failed", "error":err.to_string()});
                self.update_job(&mut job, "failed", Some(&result))?;
                return Err(err);
            }
        };
        let next = if lane == "lean" {
            "starting"
        } else {
            "running"
        };
        self.update_job(&mut job, next, None)?;
        Ok(Some((job, request)))
    }
}
