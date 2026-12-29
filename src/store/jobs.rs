//! Durable job requests, indexed metadata and results.
use super::{Store, digest};
use crate::{Record, now};
use anyhow::{Context, Result, ensure};
use rusqlite::{Row, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Lane {
    Lean,
    Program,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Phase {
    Queued,
    Starting,
    Running,
    Finished,
    Failed,
    Cancelled,
    Interrupted,
    Superseded,
}

impl Phase {
    pub fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Starting | Self::Running)
    }
}

pub(crate) fn job_active(status: &Value) -> bool {
    Phase::deserialize(status).is_ok_and(Phase::active)
}

// A worker's verdict and the queue's lifecycle are different. In particular
// a Lean repair is a finished check, never an execution failure.
#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Checked,
    Valid,
    Repair,
    Open,
    #[serde(alias = "completed")]
    Finished,
    Failed,
    Cancelled,
    Interrupted,
    Superseded,
}

impl Outcome {
    fn phase(self, lane: Lane) -> Result<Phase> {
        Ok(match self {
            Self::Checked | Self::Valid | Self::Repair | Self::Open if lane == Lane::Lean => {
                Phase::Finished
            }
            Self::Finished if lane == Lane::Program => Phase::Finished,
            Self::Failed => Phase::Failed,
            Self::Cancelled => Phase::Cancelled,
            Self::Interrupted => Phase::Interrupted,
            Self::Superseded => Phase::Superseded,
            _ => anyhow::bail!("Job outcome belongs to a different lane"),
        })
    }
}

// Borrow immutable identity from the persisted envelope. Extra historical
// metadata stays intact, without participating in worker dispatch.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Job<'a> {
    pub id: &'a str,
    pub root: &'a str,
    pub subject: &'a str,
    pub lane: Lane,
    pub revision: i64,
    pub version: i64,
    pub status: Phase,
    #[serde(default)]
    pub scratch: bool,
    objective_version: Option<i64>,
    outcome: Option<Outcome>,
}

enum Transition<'a> {
    Claim,
    Ready,
    Complete(&'a Value),
}

impl<'a> Job<'a> {
    pub fn read(raw: &'a Value) -> Result<Self> {
        let key = Self::deserialize(raw).context("Malformed job metadata")?;
        ensure!(
            !key.id.is_empty()
                && !key.root.is_empty()
                && !key.subject.is_empty()
                && key.version > 0
                && key.revision >= key.version,
            "Invalid job identity"
        );
        ensure!(
            key.status != Phase::Starting || key.lane == Lane::Lean,
            "Invalid job startup"
        );
        if let Some(outcome) = key.outcome {
            ensure!(
                outcome.phase(key.lane)? == key.status,
                "Job outcome mismatch for {}",
                key.id
            );
        }
        Ok(key)
    }

    fn next(&self, action: &Transition<'_>) -> Result<Phase> {
        use Phase::{Queued, Running, Starting};
        ensure!(self.status.active(), "Job already finished");
        match (self.status, action) {
            (Queued, Transition::Claim) => Ok(match self.lane {
                Lane::Lean => Starting,
                Lane::Program => Running,
            }),
            (Starting, Transition::Ready) => Ok(Running),
            (_, Transition::Complete(result)) => {
                let outcome =
                    Outcome::deserialize(&result["status"]).context("Invalid worker outcome")?;
                let status = outcome.phase(self.lane)?;
                ensure!(
                    status != Phase::Finished || self.status == Running,
                    "Job has not started"
                );
                Ok(status)
            }
            _ => anyhow::bail!("Invalid job transition from {:?}", self.status),
        }
    }
}

// Resolve older implicitly local links at the storage boundary. Keep the
// hashed request intact and check result integrity before attaching roots.
pub(crate) fn scope_job_links(value: &mut Value, root: &str) -> Result<()> {
    let bind = |link: &mut Value| -> Result<()> {
        ensure!(
            link.is_object() && link.get("root").is_none_or(|v| v == root),
            "Job reference belongs to another investigation"
        );
        link["root"] = json!(root);
        Ok(())
    };
    if let Some(target) = value.get_mut("target").filter(|v| v.is_object()) {
        bind(target)?;
    }
    for field in ["pins", "requires", "reused"] {
        if let Some(links) = value.get_mut(field).and_then(Value::as_array_mut) {
            links.iter_mut().try_for_each(bind)?;
        }
    }
    Ok(())
}

const JOB_COLUMNS: &str = "id,root,subject,version,lane,status,metadata";
const LATEST: &str = "root=?1 AND subject=?2 AND version=?3
    AND json_extract(metadata,'$.scratch') IS NOT 1 ORDER BY rowid DESC LIMIT 1";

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
    scope_job_links(&mut value, row.get_ref("root")?.as_str()?)?;
    let key = Job::read(&value)?;
    ensure!(
        key.id == id
            && key.root == row.get_ref("root")?.as_str()?
            && key.subject == row.get_ref("subject")?.as_str()?
            && key.version == row.get::<_, i64>("version")?
            && value["lane"] == row.get_ref("lane")?.as_str()?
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
        ensure!(
            result.is_some() != super::job_active(&job["status"]),
            "Job state and result disagree"
        );
        if let Some(data) = result {
            let mut result: Value = self.unpack(data)?;
            let key = Job::read(&job)?;
            scope_job_links(&mut result, key.root)?;
            ensure!(
                Outcome::deserialize(&result["status"])?.phase(key.lane)? == key.status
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

    pub fn job_summary(&self, id: &str) -> Result<Value> {
        self.lookup_job("id=?1", [id], Detail::Metadata)?
            .context("Unknown job")
    }

    /// A scoped trial carries its evidence with its immutable request. Load
    /// it only on the final read, never on each scheduler poll or listing.
    pub fn receipt(&self, metadata: Value, full: bool) -> Result<Value> {
        if super::job_active(&metadata["status"]) && !full {
            return Ok(metadata);
        }
        let id = metadata["id"].as_str().context("Missing job ID")?;
        let mut job = self.job(id, full || metadata["scoped"] == true)?;
        if job["lane"] == "program" && job["request"].is_object() {
            let first = &job["request"]["inputs"][0];
            let scope = job["request"]
                .get("scope")
                .or_else(|| first.get("testScope"))
                .cloned();
            let witness = first.get("witness").cloned();
            if !full {
                job.as_object_mut().unwrap().remove("request");
            }
            if let Some(scope) = scope {
                job["scope"] = scope;
            }
            if let Some(witness) = witness {
                job["witness"] = witness;
            }
        }
        Ok(job)
    }

    pub fn latest(&self, r: &Record) -> Result<Option<Value>> {
        self.lookup_job(LATEST, params![r.root, r.id, r.version], Detail::Metadata)
    }

    pub fn latest_result(&self, r: &Record) -> Result<Option<Value>> {
        self.lookup_job(LATEST, params![r.root, r.id, r.version], Detail::Output)
    }

    /// Development checks preserve the latest certificate. An unsuccessful
    /// recertification supersedes it, even if a later ordinary check succeeds.
    pub fn certificate(&self, r: &Record, epoch: &str, env: &str) -> Result<Option<Value>> {
        self.lookup_job(
            "rowid=(SELECT rowid FROM jobs
                    WHERE root=?1 AND subject=?2 AND version=?3 AND lane='lean'
                      AND json_extract(metadata,'$.scratch') IS NOT 1
                      AND json_extract(metadata,'$.mode')='certify'
                      AND json_extract(metadata,'$.epoch')=?4
                      AND json_extract(metadata,'$.environment')=?5
                    ORDER BY rowid DESC LIMIT 1)
             AND status='finished' AND result IS NOT NULL
             AND json_extract(metadata,'$.outcome')='checked'",
            params![r.root, r.id, r.version, epoch, env],
            Detail::Full,
        )
    }

    pub fn submit(&self, job: &mut Value, req: &Value) -> Result<()> {
        let root = Job::read(job)?.root.to_owned();
        scope_job_links(job, &root)?;
        ensure!(
            job["status"] == "queued" && job.get("resultHash").is_none(),
            "Expected a queued job"
        );
        self.atomic(|| {
            let payload = self.packed(req)?;
            job["inputHash"] = json!(payload_hash(&payload));
            let key = Job::read(job)?;
            self.db.execute(
                "INSERT INTO jobs(id,root,subject,version,lane,status,metadata,request,result)
                 VALUES(?1,?2,?3,?4,?5,'queued',?6,?7,NULL)",
                params![
                    key.id,
                    key.root,
                    key.subject,
                    key.version,
                    job["lane"].as_str(),
                    job.to_string(),
                    payload
                ],
            )?;
            self.job_event(&key, job)
        })
    }

    fn job_event(&self, key: &Job<'_>, job: &Value) -> Result<()> {
        if key.scratch {
            return Ok(());
        }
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
        self.transition(job, Transition::Ready)
    }

    pub fn finish_job(&self, job: &mut Value, result: &Value) -> Result<()> {
        self.transition(job, Transition::Complete(result))
    }

    fn transition(&self, job: &mut Value, action: Transition<'_>) -> Result<()> {
        let before = Job::read(job)?;
        let status = before.next(&action)?;
        let mut updated = job.clone();
        updated["status"] = json!(status);
        updated["updated"] = json!(now());
        match status {
            Phase::Starting => updated["starting"] = updated["updated"].clone(),
            Phase::Running => updated["started"] = updated["updated"].clone(),
            _ => (),
        }
        self.atomic(|| {
            // Check the entire submitted identity under the same transaction
            // as the update. A stale worker cannot replace the environment,
            // change a target or promote a scratch receipt to a saved proof.
            ensure!(
                self.job_summary(before.id)? == *job,
                "Stale or inconsistent job {}",
                before.id
            );
            let payload = if let Transition::Complete(result) = action {
                let data = self.packed(result)?;
                updated["outcome"] = result["status"].clone();
                updated["elapsedMs"] = result["elapsedMs"].clone();
                updated["resultHash"] = json!(payload_hash(&data));
                Some(data)
            } else {
                None
            };
            let key = Job::read(&updated)?;
            let changed = self.db.execute(
                "UPDATE jobs SET status=?1, metadata=?2, result=?3 WHERE id=?4 AND status=?5",
                params![
                    updated["status"].as_str(),
                    updated.to_string(),
                    payload,
                    key.id,
                    job["status"].as_str()
                ],
            )?;
            ensure!(changed == 1, "Unknown or inconsistent job {}", key.id);
            if !key.scratch
                && let Some(version) = key.objective_version
                && let Some(outcome @ (Outcome::Checked | Outcome::Valid)) = key.outcome
                && let Transition::Complete(result) = action
            {
                let hash = result["objectiveHash"]
                    .as_str()
                    .context("Missing Lean objective identity")?;
                self.seal(
                    key.root,
                    version,
                    hash,
                    key.subject == key.root && outcome == Outcome::Valid,
                )?;
            }
            self.job_event(&key, &updated)
        })?;
        updated
            .as_object_mut()
            .and_then(|obj| obj.remove("resultHash"));
        *job = updated;
        Ok(())
    }

    /// Drive synthetic workers through the same claims as production.
    #[cfg(test)]
    pub fn claim_for_test(&self, job: &mut Value) -> Result<()> {
        let lane = job["lane"].as_str().unwrap();
        let (mut claimed, _) = self.pick(lane)?.context("No queued job")?;
        assert_eq!(claimed["id"], job["id"]);
        if lane == "lean" {
            self.mark_running(&mut claimed)?;
        }
        *job = claimed;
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
        self.transition(&mut job, Transition::Claim)?;
        Ok(Some((job, request)))
    }
}
