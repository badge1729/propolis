//! Read the committed snapshot through the same decoders used by the service.
use super::*;
use crate::model::History;
use std::collections::BTreeMap;

fn timestamp(value: Option<&str>) -> Result<()> {
    let value = value.context("Missing history timestamp")?;
    let stamp = value
        .parse::<jiff::Timestamp>()
        .context("Invalid history timestamp")?;
    ensure!(
        format!("{stamp:.3}") == value,
        "Expected a UTC millisecond timestamp"
    );
    Ok(())
}

// Browsing uses insertion order for revisions and attempts. The event log is
// authoritative across all roots, even when two writes have the same clock time.
fn check_order(db: &Connection) -> Result<()> {
    let mut query = db.prepare(
        "SELECT r.rowid,j.rowid FROM events e
         LEFT JOIN records r ON json_extract(e.data,'$.job') IS NULL
           AND (r.root,r.id,r.revision)=(e.root,e.id,e.revision)
         LEFT JOIN jobs j ON json_extract(e.data,'$.status')='queued'
           AND j.id=json_extract(e.data,'$.job')
         ORDER BY e.seq",
    )?;
    let mut rows = query.query([])?;
    let mut previous = [0i64; 2];
    while let Some(row) = rows.next()? {
        for (column, last) in previous.iter_mut().enumerate() {
            if let Some(id) = row.get::<_, Option<i64>>(column)? {
                ensure!(id > *last, "Stored order disagrees with the activity log");
                *last = id;
            }
        }
    }
    Ok(())
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Audit {
    roots: Vec<String>,
    revisions: u64,
    jobs: u64,
    scratch_jobs: u64,
    scratch_logical_bytes: u64,
    schema: i64,
}

impl Store {
    pub(crate) fn snapshot(project: &Path, dest: &Path) -> Result<()> {
        let source = Self::observer(project)?;
        // Pin a single WAL snapshot even if agents continue writing.
        let _tx = source.transaction()?;
        source.db.backup(
            rusqlite::MAIN_DB,
            dest,
            None::<fn(rusqlite::backup::Progress)>,
        )?;
        Ok(())
    }

    pub(crate) fn audit(project: &Path) -> Result<Audit> {
        let store = Self::observer(project)?;
        let db = &store.db;
        let _tx = store.transaction()?;
        schema::validate(db)?;
        let integrity: String = db.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        ensure!(
            integrity == "ok",
            "SQLite integrity check failed: {integrity}"
        );
        ensure!(
            db.prepare("PRAGMA foreign_key_check")?
                .query([])?
                .next()?
                .is_none(),
            "Broken database reference"
        );
        check_order(db)?;
        let mut pins =
            db.prepare("SELECT version FROM records WHERE root=? AND id=? AND revision=?")?;
        let mut count = 0i64;
        let mut event_count = 0i64;
        let mut head_count = 0i64;
        let mut transitions = BTreeMap::new();
        ensure!(db.query_row("SELECT NOT EXISTS(SELECT 1 FROM sealed s LEFT JOIN records r
            ON r.root=s.root AND r.id=s.root AND r.revision=s.version WHERE r.version IS NOT s.version
            OR (s.objective_hash IS NOT NULL AND (length(s.objective_hash)!=64 OR s.objective_hash GLOB '*[^a-f0-9]*')))", [], |r| r.get::<_,bool>(0))?,
            "Invalid objective seal");
        let mut index = db.prepare(
            "SELECT h.area,h.objective,h.preview,r.data,h.kind FROM heads h
            JOIN records r USING(root,id,revision) WHERE h.root=?1 AND h.id=?2 AND h.revision=?3",
        )?;
        let roots = store.root_ids()?;
        let mut expected = std::collections::BTreeSet::new();
        for root in &roots {
            let mut history = History::default();
            let mut activity = db.prepare_cached(
                "SELECT e.seq,e.id,e.revision,e.data,j.lane,j.version,
                 CASE WHEN json_extract(j.metadata,'$.outcome') IN ('valid','checked') THEN json_extract(j.metadata,'$.objectiveVersion') END
                 FROM events e LEFT JOIN jobs j ON j.id=json_extract(e.data,'$.job')
                  AND j.root=e.root AND j.subject=e.id AND json_extract(j.metadata,'$.revision')=e.revision
                  AND json_extract(e.data,'$.agent') IS json_extract(j.metadata,'$.agent')
                  AND json_extract(e.data,'$.title') IS json_extract(j.metadata,'$.title')
                  AND json_extract(e.data,'$.updated')=json_extract(j.metadata,
                    CASE json_extract(e.data,'$.status') WHEN 'queued' THEN '$.submitted'
                    WHEN 'starting' THEN '$.starting' WHEN 'running' THEN '$.started' ELSE '$.updated' END)
                 WHERE e.root=?1 ORDER BY e.seq")?;
            let mut events = activity.query([root])?;
            while let Some(row) = events.next()? {
                event_count += 1;
                let seq: i64 = row.get(0)?;
                let event: Activity = serde_json::from_str(row.get_ref(3)?.as_str()?)?;
                timestamp(event.updated.as_deref()).with_context(|| format!("Event {seq}"))?;
                ensure!(
                    seq > 0
                        && event.root == *root
                        && event.id == row.get_ref(1)?.as_str()?
                        && event.revision == row.get::<_, i64>(2)?
                        && !event.extra.contains_key("seq"),
                    "Event identity mismatch at sequence {seq}"
                );
                if event.kind == "job" {
                    let id = event.job.context("Missing job id")?;
                    let lane = match row.get_ref(4)?.as_str_or_null()? {
                        Some("lean") => Lane::Lean,
                        Some("program") => Lane::Program,
                        _ => anyhow::bail!("Job event has no matching attempt"),
                    };
                    ensure!(
                        history.graph.get(&event.id)?.revision >= event.revision,
                        "Job precedes revision at event {seq}"
                    );
                    let phase = Phase::advance(
                        transitions.get(&id).copied(),
                        Phase::parse(&event.status)?,
                        lane,
                    )
                    .with_context(|| format!("Invalid history for job {id}"))?;
                    if phase == Phase::Finished {
                        if lane == Lane::Program {
                            history.finished.insert((event.id, row.get::<_, i64>(5)?));
                        } else if let Some(version) = row.get::<_, Option<i64>>(6)? {
                            ensure!(
                                history.graph.get(root)?.version == version,
                                "Sealed a superseded objective"
                            );
                            history.sealed = true;
                        }
                    }
                    transitions.insert(id, phase);
                    continue;
                }
                let item = store.record(root, &event.id, event.revision)?;
                ensure!(
                    event.job.is_none()
                        && event.kind == item.kind().storage_name()
                        && event.title.as_ref() == Some(&item.title)
                        && event.agent.as_ref() == Some(&item.agent)
                        && event.updated.as_ref() == Some(&item.updated),
                    "Revision event mismatch at {seq}"
                );
                history
                    .admit_revision(&store, item, &event.status)
                    .with_context(|| format!("Invalid revision at event {seq}"))?;
                count += 1;
            }
            for item in history.graph.records {
                head_count += 1;
                let mut heads = index.query(params![root, item.id, item.revision])?;
                let head = heads.next()?.context("Missing head index")?;
                ensure!(
                    head.get_ref(0)?.as_str()? == item.area
                        && head.get_ref(4)?.as_str()? == item.kind().as_str()
                        && head.get_ref(1)?.as_str_or_null()?
                            == (item.id == *root).then(|| item.title.trim()),
                    "Incorrect area or title index for {}",
                    item.id
                );
                let preview = Self::preview(&item, head.get_ref(3)?.as_str()?)?;
                let cached = head.get_ref(2)?.as_str_or_null()?;
                ensure!(
                    cached == preview.as_deref(),
                    "Incorrect preview for {}",
                    item.id
                );
                for (input, role) in item.indexed_links() {
                    expected.insert((root.clone(), item.id.clone(), input.id.clone(), role));
                }
            }
        }
        let totals = db.query_row("SELECT (SELECT count(*) FROM records), (SELECT count(*) FROM events), (SELECT count(*) FROM heads)",
            [],|r| Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?)))?;
        ensure!(
            totals == (count, event_count, head_count),
            "Incomplete workspace history"
        );
        let mut inputs = db.prepare("SELECT root,subject,input,verdict FROM head_inputs")?;
        for entry in inputs.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))? {
            ensure!(
                expected.remove(&entry?),
                "Unexpected dependency index entry"
            );
        }
        ensure!(expected.is_empty(), "Incomplete dependency index");
        let mut seals = std::collections::BTreeSet::new();
        let mut jobs = 0;
        let mut scratch = 0;
        let mut scratch_bytes = 0u64;
        for id in db
            .prepare("SELECT id FROM jobs")?
            .query_map([], |r| r.get::<_, String>(0))?
        {
            let raw = store.job(&id?, true)?;
            let job = &raw;
            timestamp(job.submitted.as_deref())?;
            timestamp(job.updated.as_deref())?;
            for stamp in job.starting.iter().chain(&job.started) {
                timestamp(Some(stamp))?;
            }
            if job.scratch {
                ensure!(roots.contains(&job.root), "Missing scratch investigation");
                scratch += 1;
                scratch_bytes += serde_json::to_vec(&raw)?.len() as u64;
            } else {
                ensure!(
                    transitions.remove(&job.id) == Some(job.status),
                    "Missing or inconsistent final event for {}",
                    job.id
                );
                if let Some(result) = job.result.as_deref()
                    && let Some((version, hash)) = job.evidence(&store, result)?
                {
                    store.verify_objective(&job.root, version, hash)?;
                    seals.insert((job.root.clone(), version));
                }
                let version: i64 = pins
                    .query_row(params![job.root, job.subject, job.revision], |r| r.get(0))
                    .context("Job refers to missing revision")?;
                ensure!(
                    version == job.version,
                    "Job subject version mismatch for {}",
                    job.id
                );
            }
            jobs += 1;
        }
        ensure!(transitions.is_empty(), "Unexpected scratch activity");
        let bound: i64 = db.query_row("SELECT count(*) FROM sealed", [], |r| r.get(0))?;
        ensure!(
            bound == seals.len() as i64,
            "Objective seal has no matching evidence"
        );
        for pair in db
            .prepare("SELECT hash,bytes FROM attachments")?
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
            })?
        {
            let (hash, bytes) = pair?;
            ensure!(digest(bytes) == hash, "Invalid attachment {hash}");
        }
        Ok(Audit {
            roots,
            revisions: count.try_into()?,
            jobs,
            scratch_jobs: scratch,
            scratch_logical_bytes: scratch_bytes,
            schema: schema::SCHEMA_VERSION,
        })
    }
}
