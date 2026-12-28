//! Desktop fallback for projects without a reachable service. Open SQLite as
//! an ordinary WAL reader so committed frames are visible between polls.
use super::{Store, schema::SCHEMA_VERSION};
use crate::{model::Graph, views};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

impl Store {
    // Deliberately skip initialize(), writer.lock, recovery and worker startup.
    // A fresh connection also releases the WAL read mark after every poll.
    fn observer(project: &Path) -> Result<Self> {
        let home = project.join(".propolis");
        let db = Connection::open_with_flags(
            home.join("workspace.sqlite3"),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.busy_timeout(Duration::from_millis(50))?;
        db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        ensure!(
            version == SCHEMA_VERSION,
            "Use the project service to open schema version {version}"
        );
        Ok(Self {
            db,
            blobs: Some(home.join("objects")),
            _lock: None,
        })
    }

    pub(crate) fn observed_roots(project: &Path) -> Result<Vec<Value>> {
        let reader = Self::observer(project)?;
        let _tx = reader.db.unchecked_transaction()?;
        let mut roots = Vec::new();
        for root in reader.heads(None, true)? {
            let last = reader.events(&root.id, None, 1)?.pop();
            let updated = last
                .as_ref()
                .and_then(|event| event["updated"].as_str())
                .unwrap_or(&root.updated);
            roots.push(json!({
                "id":root.id, "title":root.title, "agent":root.agent, "updated":updated
            }));
        }
        Ok(roots)
    }

    pub(crate) fn observed_snapshot(
        project: &Path,
        root: &str,
        since: Option<u64>,
    ) -> Result<Option<Value>> {
        let reader = Self::observer(project)?;
        let tx = reader.db.unchecked_transaction()?;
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
        let events = reader.events(root, None, 40)?;
        let graph = Graph::new(reader.heads(Some(root), false)?);
        // Only the running verifier knows its epoch and Lean environment.
        // Use an independent epoch so old checks remain historical.
        let rows = graph.enrich(&reader, &uuid::Uuid::new_v4().to_string(), "")?;
        tx.commit()?;
        let request = json!({"op":"snapshot","root":root});
        Ok(Some(views::query(project, &request, &rows, &events)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Record;

    fn root() -> Record {
        Record {
            id: "r".into(),
            root: "r".into(),
            kind: "problem".into(),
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
            &json!({
                "id":"wait", "root":"r", "subject":"r", "revision":1, "version":1,
                "status":"queued", "lane":"lean", "updated":"2026-01-02"
            }),
            &json!({}),
        )?;
        let first = Store::observed_snapshot(project, "r", None)?.unwrap();
        assert_eq!(first["objective"], "Question");
        let cursor = first["events"][1]["seq"].as_u64().unwrap();
        let tx = writer.db.unchecked_transaction()?;
        let note = Record {
            id: "@1".into(),
            kind: "note".into(),
            title: "Note".into(),
            content: "α".repeat(9000),
            updated: "2026-01-03".into(),
            ..root()
        };
        writer.append(&note, "write")?;
        assert!(Store::observed_snapshot(project, "r", Some(cursor))?.is_none());
        assert_eq!(Store::observed_roots(project)?[0]["updated"], "2026-01-02");
        tx.commit()?;
        let frame = Store::observed_snapshot(project, "r", Some(cursor))?.unwrap();
        assert_eq!(frame["items"][0]["content"], note.content);
        assert_eq!(Store::observed_roots(project)?[0]["updated"], note.updated);
        assert_eq!(writer.job("wait", false)?["status"], "queued");
        Ok(())
    }

    #[test]
    fn observation_never_revives_a_verification() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let project = dir.path();
        let writer = Store::open(project, false)?;
        writer.append(&root(), "start")?;
        let mut job = json!({
            "id":"done", "root":"r", "subject":"r", "revision":1, "version":1,
            "status":"queued", "lane":"lean", "epoch":"old", "environment":"old"
        });
        writer.submit(&job, &json!({}))?;
        writer.update_job(&mut job, "finished", Some(&json!({"status":"checked"})))?;
        let frame = Store::observed_snapshot(project, "r", None)?.unwrap();
        let goal = &frame["notebooks"][0];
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
        drop(reader);
        writer.db.pragma_update(None, "user_version", 1)?;
        assert!(Store::observed_roots(project).is_err());
        let version: i64 = writer
            .db
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        assert_eq!(version, 1);
        Ok(())
    }
}
