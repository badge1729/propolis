//! WAL snapshots for service queries and the read-only desktop fallback.
use super::{Storage, Store, schema::SCHEMA_VERSION};
use crate::{
    protocol::{Op, Query},
    views,
};
use anyhow::{Context, Result, ensure};
use rusqlite::OpenFlags;
use serde_json::Value;
use std::{path::Path, time::Duration};

#[derive(Clone, Default, serde::Serialize)]
pub(crate) struct SessionRoot {
    pub id: String,
    pub title: String,
    pub agent: String,
    pub updated: String,
    pub files: i64,
}

impl Store {
    // Deliberately skip initialize(), writer.lock, recovery and worker startup.
    // One connection owns one snapshot. Begin before reading the schema so
    // a concurrent commit cannot change the data after that check. Closing
    // the read-only connection releases its WAL read mark.
    pub(super) fn read_only(project: &Path) -> Result<Option<Self>> {
        if !Self::database_exists(project)? {
            return Ok(None);
        }
        let db = super::connect(
            &project.join(super::DB),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.busy_timeout(Duration::from_millis(50))?;
        db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; BEGIN;")?;
        Ok(Some(Self {
            db,
            storage: Storage::Snapshot,
        }))
    }

    pub(crate) fn observer(project: &Path) -> Result<Self> {
        let reader = Self::read_only(project)?.context("Missing workspace database")?;
        let version: i64 = reader
            .db
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        ensure!(
            version == SCHEMA_VERSION,
            "Use the project service to open schema version {version}"
        );
        Ok(reader)
    }

    pub(crate) fn observed_roots(project: &Path) -> Result<Vec<SessionRoot>> {
        let reader = Self::observer(project)?;
        // One indexed lookup per activity tail, without preparing and
        // stepping two additional statements for every investigation.
        let mut statement = reader.db.prepare(
            "SELECT e.seq,e.id,e.revision,e.data,
                    h.root,h.revision AS head,coalesce(h.preview,r.data) AS summary,
                    (SELECT count(*) FROM heads WHERE root=h.root) AS files
             FROM heads h JOIN records r USING(root,id,revision)
             LEFT JOIN events e ON e.seq=(SELECT max(seq) FROM events WHERE root=h.root)
             WHERE h.id=h.root ORDER BY r.rowid",
        )?;
        let mut rows = statement.query([])?;
        let mut roots = Vec::new();
        while let Some(row) = rows.next()? {
            let root = reader.summary(row)?;
            let updated = if row.get::<_, Option<i64>>(0)?.is_none() {
                root.updated
            } else {
                super::Event::from_row(&root.id, row)?
                    .data
                    .updated
                    .unwrap_or(root.updated)
            };
            roots.push(SessionRoot {
                files: row.get("files")?,
                id: root.id,
                title: root.title,
                agent: root.agent,
                updated,
            });
        }
        Ok(roots)
    }

    pub(crate) fn observed_snapshot(
        project: &Path,
        root: &str,
        since: Option<u64>,
    ) -> Result<Option<Value>> {
        // Only the running verifier knows its epoch and Lean environment.
        let request = Query {
            op: Op::Snapshot,
            compact: true,
            root: Some(root.into()),
            ..Default::default()
        };
        let (rows, events) = {
            let reader = Self::observer(project)?;
            if let Some(cursor) = since {
                let latest: Option<i64> = reader.db.query_row(
                    "SELECT max(seq) FROM events WHERE root=?1",
                    [root],
                    |row| row.get(0),
                )?;
                if latest.and_then(|seq| u64::try_from(seq).ok()) == Some(cursor) {
                    return Ok(None);
                }
            }
            (
                reader.view_rows(root, &request, None)?,
                reader.events(root, None, 40)?,
            )
        };
        Ok(Some(views::query(&request, &rows, &events)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Record;
    use serde_json::json;

    fn root() -> Record {
        Record {
            id: "r".into(),
            root: "r".into(),
            body: crate::Body::from(crate::Kind::from("problem")),
            title: "Question".into(),
            version: 1,
            revision: 1,
            updated: "2026-01-01".into(),
            ..Record::default()
        }
    }

    #[test]
    fn observes_only_committed_wal_frames_without_interrupting_jobs() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let project = dir.path();
        let writer = Store::open(project, false)?;
        writer.append(&root(), "start")?;
        writer.submit(
            &mut serde_json::from_value(json!({
                "id":"wait", "root":"r", "subject":"r", "revision":1, "version":1,
                "status":"queued", "lane":"lean", "updated":"2026-01-02"
            }))?,
            &json!({}),
        )?;
        let first = Store::observed_snapshot(project, "r", None)?.unwrap();
        assert_eq!(first["objective"], "Question");
        let cursor = first["events"][1]["seq"].as_u64().unwrap();
        let tx = writer.db.unchecked_transaction()?;
        let note = Record {
            id: "@1".into(),
            body: crate::Body::from(crate::Kind::from("note")),
            title: "Note".into(),
            content: format!("{}needle", "α".repeat(9000)),
            updated: "2026-01-03".into(),
            ..root()
        };
        writer.append(&note, "write")?;
        assert!(Store::observed_snapshot(project, "r", Some(cursor))?.is_none());
        assert_eq!(Store::observed_roots(project)?[0].updated, "2026-01-02");
        tx.commit()?;
        let frame = Store::observed_snapshot(project, "r", Some(cursor))?.unwrap();
        assert_eq!(frame["records"][1]["id"], note.id);
        assert!(frame["records"][1].get("content").is_none());
        assert_eq!(Store::observed_roots(project)?[0].updated, note.updated);
        assert_eq!(writer.job("wait", false)?.status.name(), "queued");
        Ok(())
    }

    #[test]
    fn catalog_binds_each_count_and_latest_event_to_its_investigation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let writer = Store::open(dir.path(), false)?;
        writer.append(&root(), "open")?;
        let other = Record {
            id: "s".into(),
            root: "s".into(),
            title: "Second".into(),
            ..root()
        };
        writer.append(&other, "open")?;
        writer.append(
            &Record {
                id: "@1".into(),
                body: crate::Body::Document,
                updated: "2026-03-01".into(),
                ..root()
            },
            "write",
        )?;
        let rows = Store::observed_roots(dir.path())?;
        assert_eq!((rows[0].files, rows[0].updated.as_str()), (2, "2026-03-01"));
        assert_eq!((rows[1].files, rows[1].updated.as_str()), (1, "2026-01-01"));
        assert_eq!(writer.catalog()?[0].updated, "2026-01-01");
        writer
            .db
            .execute("UPDATE events SET id='other' WHERE id='@1'", [])?;
        assert!(Store::observed_roots(dir.path()).is_err());
        Ok(())
    }

    #[test]
    fn observation_never_revives_a_verification() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let project = dir.path();
        let writer = Store::open(project, false)?;
        writer.append(&root(), "start")?;
        let job = json!({
            "id":"done", "root":"r", "subject":"r", "revision":1, "version":1,
            "status":"queued", "lane":"lean", "epoch":"old", "environment":"old"
        });
        let mut job = serde_json::from_value(job)?;
        writer.submit(&mut job, &json!({}))?;
        writer.claim_for_test(&mut job)?;
        writer.finish_fixture(&mut job, &json!({"status":"checked"}))?;
        let frame = Store::observed_snapshot(project, "r", None)?.unwrap();
        let goal = &frame["records"][0];
        assert_eq!(goal["previouslyChecked"], true);
        assert_eq!(goal["status"], "open");
        assert!(goal.get("check").is_none());
        Ok(())
    }

    #[test]
    fn observation_never_creates_or_migrates_a_workspace() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let project = dir.path();
        assert!(Store::observed_roots(project).is_err());
        assert!(!project.join(".propolis").exists());
        let writer = Store::open(project, false)?;
        let reader = Store::observer(project)?;
        assert!(reader.db.execute("DELETE FROM events", []).is_err());
        writer.db.pragma_update(None, "user_version", 1)?;
        // A committed schema change is visible only to the next observer.
        let pinned: i64 = reader
            .db
            .pragma_query_value(None, "user_version", |r| r.get(0))?;
        assert_eq!(pinned, SCHEMA_VERSION);
        assert!(Store::observed_roots(project).is_err());
        let version: i64 = writer
            .db
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        assert_eq!(version, 1);
        Ok(())
    }
}
