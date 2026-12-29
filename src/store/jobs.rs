//! Durable job requests, indexed metadata and results.
use super::{Store, digest};
use crate::{Record, now};
use anyhow::{Context, Result, ensure};
use rusqlite::{Row, params};
use serde::Deserialize;
use serde_json::{Value, json};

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
const LATEST: &str = "root=?1 AND subject=?2 AND version=?3 ORDER BY rowid DESC LIMIT 1";

enum Detail {
    Metadata,
    Output,
    Full,
}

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
    let checksum = value.as_object_mut().and_then(|v| v.remove("resultHash"));
    Ok((value, checksum))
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

    pub fn jobs_for(
        &self,
        root: &str,
        subject: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<Value>> {
        self.job_metadata(
            "root=?1 AND (?2 IS NULL OR subject=?2) ORDER BY rowid DESC LIMIT ?3 OFFSET ?4",
            params![root, subject, limit, offset],
        )
    }

    pub fn pending_jobs(&self, root: Option<&str>) -> Result<Vec<Value>> {
        self.job_metadata(
            "status IN ('queued','starting','running') AND (?1 IS NULL OR root=?1) ORDER BY rowid",
            [root],
        )
    }

    pub fn busy(&self) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE status IN ('queued','starting','running'))",
            [],
            |row| row.get(0),
        )?)
    }

    pub(super) fn interrupt_pending_jobs(&self) -> Result<()> {
        // Recovery must never load or relaunch a pending request.
        let result =
            json!({"status":"interrupted", "error":"Service interrupted before completion."});
        for mut job in self.pending_jobs(None)? {
            self.finish_job(&mut job, &result)?;
        }
        Ok(())
    }

    pub fn cancel_queued(&self) -> Result<()> {
        self.atomic(|| {
            let result = json!({"status":"cancelled"});
            for mut job in self.job_metadata("status='queued'", [])? {
                self.finish_job(&mut job, &result)?;
            }
            Ok(())
        })
    }

    fn request(&self, job: &Value, payload: &str) -> Result<Value> {
        if let Some(hash) = job.get("inputHash") {
            ensure!(*hash == payload_hash(payload), "Job input hash mismatch");
        }
        self.unpack(payload)
    }

    fn lookup_job(
        &self,
        filter: &'static str,
        args: impl rusqlite::Params,
        detail: Detail,
    ) -> Result<Option<Value>> {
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
            job["request"] = self.request(&job, row.get_ref("request")?.as_str()?)?;
        }
        let result = row.get_ref("result")?.as_str_or_null()?;
        if let Some(expected) = checksum {
            let data = result.context("Missing job result")?;
            ensure!(
                expected == payload_hash(data),
                "Job result hash mismatch for {}",
                job["id"]
            );
        }
        if let Some(data) = result {
            let result: Value = self.unpack(data)?;
            ensure!(
                result["status"].is_string()
                    && job.get("outcome").is_none_or(|v| *v == result["status"]),
                "Job outcome mismatch for {}",
                job["id"]
            );
            job["result"] = result;
        }
        Ok(Some(job))
    }

    pub fn job(&self, id: &str, full: bool) -> Result<Value> {
        let detail = if full { Detail::Full } else { Detail::Output };
        self.lookup_job("id=?1", [id], detail)?
            .context("Unknown job")
    }

    pub fn latest(&self, r: &Record) -> Result<Option<Value>> {
        self.lookup_job(LATEST, params![r.root, r.id, r.version], Detail::Metadata)
    }

    pub fn latest_result(&self, r: &Record) -> Result<Option<Value>> {
        self.lookup_job(LATEST, params![r.root, r.id, r.version], Detail::Output)
    }

    /// A later development check does not erase a successful certificate.
    pub fn certificate(&self, r: &Record, epoch: &str, env: &str) -> Result<Option<Value>> {
        self.lookup_job(
            "root=?1 AND subject=?2 AND version=?3 AND lane='lean'
             AND status='finished' AND result IS NOT NULL
             AND json_extract(metadata,'$.mode')='certify'
             AND json_extract(metadata,'$.outcome')='checked'
             AND json_extract(metadata,'$.epoch')=?4
             AND json_extract(metadata,'$.environment')=?5
             ORDER BY rowid DESC LIMIT 1",
            params![r.root, r.id, r.version, epoch, env],
            Detail::Full,
        )
    }

    pub fn submit(&self, job: &mut Value, req: &Value) -> Result<()> {
        ensure!(job["status"] == "queued", "Expected a queued job");
        self.atomic(|| {
            let payload = self.packed(req)?;
            job["inputHash"] = json!(payload_hash(&payload));
            let key = Identity::deserialize(&*job).context("Malformed job metadata")?;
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
                    payload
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

    pub fn mark_running(&self, job: &mut Value) -> Result<()> {
        self.transition(job, "running", None)
    }

    pub fn finish_job(&self, job: &mut Value, result: &Value) -> Result<()> {
        let outcome = result["status"]
            .as_str()
            .context("Missing worker outcome")?;
        let status = match outcome {
            "failed" | "cancelled" | "superseded" | "interrupted" => outcome,
            _ => "finished",
        };
        self.transition(job, status, Some(result))
    }

    fn transition(&self, job: &mut Value, status: &str, result: Option<&Value>) -> Result<()> {
        ensure!(super::job_active(&job["status"]), "Job already finished");
        let previous = job["status"].as_str().context("Missing job status")?;
        let mut updated = job.clone();
        updated["status"] = json!(status);
        updated["updated"] = json!(now());
        match status {
            "starting" => updated["starting"] = updated["updated"].clone(),
            "running" => updated["started"] = updated["updated"].clone(),
            _ => (),
        }
        self.atomic(|| {
            let payload = result.map(|v| self.packed(v)).transpose()?;
            if let (Some(r), Some(data)) = (result, &payload) {
                updated["outcome"] = r["status"].clone();
                updated["elapsedMs"] = r["elapsedMs"].clone();
                updated["resultHash"] = json!(payload_hash(data));
            }
            let key = Identity::deserialize(&updated).context("Malformed job metadata")?;
            let changed = self.db.execute(
                "UPDATE jobs SET status=?1, metadata=?2, result=?3
                 WHERE id=?4 AND root=?5 AND subject=?6 AND version=?7 AND lane=?8
                   AND json_extract(metadata,'$.revision')=?9 AND status=?10",
                params![
                    status,
                    updated.to_string(),
                    payload,
                    key.id,
                    key.root,
                    key.subject,
                    key.version,
                    key.lane,
                    key.revision,
                    previous
                ],
            )?;
            ensure!(changed == 1, "Unknown or inconsistent job {}", key.id);
            if status == "finished"
                && key.lane == "lean"
                && let Some(version) = updated["objectiveVersion"].as_i64()
                && matches!(updated["outcome"].as_str(), Some("checked" | "valid"))
            {
                self.seal(key.root, version)?;
            }
            self.job_event(&key, &updated)
        })?;
        updated
            .as_object_mut()
            .and_then(|obj| obj.remove("resultHash"));
        *job = updated;
        Ok(())
    }

    pub fn pick(&self, lane: &str) -> Result<Option<(Value, Value)>> {
        let (mut job, request) = {
            let mut stmt = self.db.prepare_cached(&format!(
                "SELECT {JOB_COLUMNS},request FROM jobs WHERE lane=?1 AND status='queued' ORDER BY rowid LIMIT 1"
            ))?;
            let mut rows = stmt.query([lane])?;
            let Some(row) = rows.next()? else {
                return Ok(None);
            };
            let (job, _) = decode_job(row)?;
            // Historic requests without a checksum remain readable, never runnable.
            let request = if job["inputHash"].is_string() {
                self.request(&job, row.get_ref("request")?.as_str()?)
            } else {
                Err(anyhow::anyhow!("Missing job input hash"))
            };
            (job, request)
        };
        let request = match request {
            Ok(req) => req,
            Err(err) => {
                self.finish_job(
                    &mut job,
                    &json!({"status":"failed","error":err.to_string()}),
                )?;
                return Err(err);
            }
        };
        let next = if lane == "lean" {
            "starting"
        } else {
            "running"
        };
        self.transition(&mut job, next, None)?;
        Ok(Some((job, request)))
    }
}
