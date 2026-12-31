//! WAL snapshots for service queries and the read-only desktop fallback.
use super::{Store, schema::SCHEMA_VERSION};
use crate::{
    protocol::{MAX_SEARCH_HITS, Op, Query},
    views,
};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

impl Store {
    // Deliberately skip initialize(), writer.lock, recovery and worker startup.
    // A fresh connection also releases the WAL read mark after every poll.
    pub(crate) fn observer(project: &Path) -> Result<Self> {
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
        Ok(Self { db, _lock: None })
    }
}

impl Store {
    pub(crate) fn observed_roots(project: &Path) -> Result<Vec<Value>> {
        let reader = Self::observer(project)?;
        let _tx = reader.transaction()?;
        let mut roots = Vec::new();
        for root in reader.catalog()? {
            let last = reader.events(&root.id, None, 1)?.pop();
            let updated = last
                .as_ref()
                .and_then(|event| event.updated.as_deref())
                .unwrap_or(&root.updated);
            let files: i64 = reader.db.query_row(
                "SELECT count(*) FROM heads WHERE root=?1",
                [&root.id],
                |row| row.get(0),
            )?;
            roots.push(json!({
                "id":root.id, "title":root.title, "agent":root.agent, "updated":updated, "files":files
            }));
        }
        Ok(roots)
    }
}

impl Store {
    pub(crate) fn observed_snapshot(
        project: &Path,
        root: &str,
        since: Option<u64>,
    ) -> Result<Option<Value>> {
        let reader = Self::observer(project)?;
        let tx = reader.transaction()?;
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
        // Only the running verifier knows its epoch and Lean environment.
        let request = Query {
            op: Op::Snapshot,
            compact: true,
            root: Some(root.into()),
            ..Default::default()
        };
        let rows = reader.view_rows(root, &request, None)?;
        tx.commit()?;
        Ok(Some(views::query(&request, &rows, &events)?))
    }

    pub(crate) fn observed_read(
        project: &Path,
        root: &str,
        id: &str,
        revision: i64,
        job: Option<&str>,
    ) -> Result<Value> {
        let reader = Self::observer(project)?;
        let tx = reader.transaction()?;
        let q = Query {
            op: Op::Read,
            detail: true,
            revision: Some(revision),
            job: job.map(str::to_owned),
            ..Default::default()
        };
        let row = reader.read_selected(root, id, &q, None)?;
        tx.commit()?;
        Ok(row)
    }

    pub(crate) fn observed_search(project: &Path, root: &str, term: &str) -> Result<Value> {
        let reader = Self::observer(project)?;
        let tx = reader.transaction()?;
        let q = Query {
            op: Op::Search,
            root: Some(root.into()),
            query: Some(term.into()),
            project_files: Some(false),
            limit: Some(MAX_SEARCH_HITS),
            ..Default::default()
        };
        let mut search = views::Search::new(&q)?;
        reader.search(root, &mut search, None)?;
        tx.commit()?;
        Ok(search.finish(project))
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
        assert_eq!(Store::observed_roots(project)?[0]["updated"], "2026-01-02");
        tx.commit()?;
        let frame = Store::observed_snapshot(project, "r", Some(cursor))?.unwrap();
        assert_eq!(frame["records"][1]["id"], note.id);
        assert!(frame["records"][1].get("content").is_none());
        let detail = Store::observed_read(project, "r", "@1", 1, None)?;
        assert_eq!(detail["content"], note.content);
        let search = Store::observed_search(project, "r", "needle")?;
        assert_eq!(search["hits"][0]["id"], note.id);
        assert_eq!(Store::observed_roots(project)?[0]["updated"], note.updated);
        assert_eq!(writer.job("wait", false)?.status.name(), "queued");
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
