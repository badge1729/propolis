//! Only the service has a write handle. Records, jobs and objects commit together.
mod catalog;
pub(crate) use catalog::Investigation;
mod jobs;
pub(crate) use jobs::{Job, Lane, Phase, job_active, scope_job_links};
mod objective;
mod objects;
mod observe;
mod projection;
mod schema;
#[cfg(test)]
mod tests;

use crate::{Kind, Record, digest};
use anyhow::{Context, Result, ensure};
use fs2::FileExt;
use rusqlite::{Connection, Row, params};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};

const FOCUS: &str = "
    SELECT ?2 UNION
    SELECT subject FROM head_inputs WHERE root=?1 AND input=?2 AND verdict=1";

// Validation also needs direct non-material references. Read only the
// subject's links. Never walk chains of soft references.
const SUBJECT_LINKS: &str = "
    UNION SELECT json_extract(link.value,'$.id')
      FROM heads h CROSS JOIN records r USING(root,id,revision)
      CROSS JOIN json_each(coalesce(h.preview,r.data),'$.links') link
      WHERE h.root=?1 AND h.id=?2";

// Changing a version can affect every material dependent, including proofs
// of that statement. New links do not invalidate their unrelated users.
const CHANGE: &str = "
    WITH RECURSIVE affected(id) AS (
        SELECT ?2
        UNION
        SELECT i.subject FROM affected a CROSS JOIN head_inputs i
          ON i.root=?1 AND i.input=a.id
    )
    SELECT id FROM affected
    UNION SELECT value FROM json_each(?3)";

// UNION deduplicates shared inputs and terminates cycles. Use the selected
// IDs to drive both indexed lookups, preserving the same order as heads().
fn dependency_sql(seed: &str, links: &str) -> String {
    format!(
        "WITH RECURSIVE selected(id) AS (
               {seed}
               UNION
               SELECT i.input FROM selected s CROSS JOIN head_inputs i
                 WHERE i.root=?1 AND i.subject=s.id
             )
             SELECT r.root, r.id, r.revision, r.version, r.data
             FROM (SELECT id FROM selected {links}) s
             CROSS JOIN heads h ON h.root=?1 AND h.id=s.id
             CROSS JOIN records r ON r.root=h.root AND r.id=h.id AND r.revision=h.revision
             ORDER BY r.rowid"
    )
}

pub(crate) struct Store {
    db: Connection,
    legacy_objects: Option<PathBuf>,
    _lock: Option<File>,
}

impl Store {
    pub fn open(project: &Path, memory: bool) -> Result<Self> {
        let (db, legacy_objects, lock) = if memory {
            (Connection::open_in_memory()?, None, None)
        } else {
            let dir = project.join(".propolis");
            fs::create_dir_all(&dir)?;
            // Keep a new local database out of the surrounding project's Git history.
            if !dir.join("workspace.sqlite3").try_exists()? {
                match File::create_new(dir.join(".gitignore")) {
                    Ok(mut file) => std::io::Write::write_all(&mut file, b"*\n")?,
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e.into()),
                }
            }
            let lock = File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(dir.join("writer.lock"))?;
            lock.try_lock_exclusive()
                .context("Workspace already open. Connect to the running service.")?;
            (
                Connection::open(dir.join("workspace.sqlite3"))?,
                Some(dir.join("objects")),
                Some(lock),
            )
        };
        let store = Self {
            db,
            legacy_objects,
            _lock: lock,
        };
        store.initialize()?;
        Ok(store)
    }

    pub fn transaction(&self) -> rusqlite::Result<rusqlite::Transaction<'_>> {
        self.db.unchecked_transaction()
    }

    // Reuse the command's transaction for batches and work submitted with
    // an edit. Standalone writes still commit their events atomically.
    fn atomic<T>(&self, write: impl FnOnce() -> Result<T>) -> Result<T> {
        if !self.db.is_autocommit() {
            return write();
        }
        let tx = self.transaction()?;
        let value = write()?;
        tx.commit()?;
        Ok(value)
    }

    fn seal(&self, root: &str, version: i64, hash: &str, explicit_pin: bool) -> Result<()> {
        ensure!(
            hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid Lean objective identity"
        );
        self.db.execute(
            "INSERT INTO sealed(root,version,objective_hash) VALUES(?1,?2,?3)
             ON CONFLICT(root,version) DO UPDATE SET objective_hash=excluded.objective_hash
             WHERE sealed.objective_hash IS NULL AND ?4",
            params![root, version, hash, explicit_pin],
        )?;
        self.verify_objective(root, version, hash)
    }

    pub fn verify_objective(&self, root: &str, version: i64, hash: &str) -> Result<()> {
        let sealed: Option<String> = self
            .db
            .query_row(
                "SELECT objective_hash FROM sealed WHERE root=?1 AND version=?2",
                params![root, version],
                |row| row.get(0),
            )
            .context("Missing objective seal")?;
        let expected = sealed.context(
            "This older seal lacks a Lean objective hash. Review the statement and its imports, then check the root with pin:true.",
        )?;
        ensure!(
            expected == hash,
            "The Lean objective or one of its definitions changed. Restore the original imports or start a new investigation."
        );
        Ok(())
    }

    pub fn sealed(&self, r: &Record) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sealed WHERE root=?1 AND version=?2)",
            params![r.root, r.version],
            |row| row.get(0),
        )?)
    }

    pub fn append(&self, r: &Record, action: &str) -> Result<()> {
        ensure!(
            r.version > 0 && r.version <= r.revision,
            "Invalid material version for {}",
            r.id
        );
        self.atomic(|| {
            let data = self.packed(r)?;
            self.db.execute(
                "INSERT INTO records(root,id,revision,version,data) VALUES(?1,?2,?3,?4,?5)",
                params![r.root, r.id, r.revision, r.version, data],
            )?;
            self.advance_head(r, &data)?;
            self.index_inputs(r)?;
            self.event(&r.root, &r.id, r.revision, json!({
                "agent":r.agent, "status":action, "kind":r.kind, "title":r.title, "updated":r.updated,
            }))
        })
    }

    fn advance_head(&self, r: &Record, data: &str) -> Result<()> {
        let preview = Self::preview(r, data)?;
        let objective = (r.id == r.root).then(|| r.title.trim());
        if r.revision == 1 {
            self.db.execute(
                "INSERT INTO heads(root,id,revision,area,preview,objective) VALUES(?1,?2,?3,?4,?5,?6)",
                params![r.root, r.id, r.revision, r.area, preview, objective],
            )?;
        } else {
            let changed = self.db.execute(
                "UPDATE heads SET revision=?3, area=?4, preview=?5, objective=?6
                 WHERE root=?1 AND id=?2 AND revision=?3-1",
                params![r.root, r.id, r.revision, r.area, preview, objective],
            )?;
            ensure!(changed == 1, "Missing previous revision for {}", r.id);
            self.db.execute(
                "DELETE FROM head_inputs WHERE root=?1 AND subject=?2",
                params![r.root, r.id],
            )?;
        }
        Ok(())
    }

    fn index_inputs(&self, r: &Record) -> Result<()> {
        let mut insert = self.db.prepare_cached(
            "INSERT OR IGNORE INTO head_inputs(root,subject,input,verdict) VALUES(?1,?2,?3,?4)",
        )?;
        for link in r.live_inputs() {
            let verdict = r.kind == Kind::Proof && link.is_conclusion();
            insert.execute(params![r.root, r.id, link.id, verdict])?;
        }
        Ok(())
    }

    fn event(&self, root: &str, id: &str, revision: i64, mut event: Value) -> Result<()> {
        event["id"] = json!(id);
        event["root"] = json!(root);
        event["revision"] = json!(revision);
        self.db.execute(
            "INSERT INTO events(root,id,revision,data) VALUES(?1,?2,?3,?4)",
            params![root, id, revision, event.to_string()],
        )?;
        Ok(())
    }

    pub fn events(&self, root: &str, after: Option<i64>, limit: i64) -> Result<Vec<Value>> {
        let order = if after.is_some() { "ASC" } else { "DESC" };
        let mut st = self.db.prepare_cached(&format!(
            "SELECT seq,id,revision,data FROM events
             WHERE root=?1 AND seq>?2 ORDER BY seq {order} LIMIT ?3"
        ))?;
        let mut rows = st.query(params![root, after.unwrap_or(0), limit])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let seq: i64 = row.get(0)?;
            let mut v: Value = serde_json::from_str(row.get_ref(3)?.as_str()?)?;
            ensure!(
                v["root"] == root
                    && v["id"] == row.get_ref(1)?.as_str()?
                    && v["revision"] == row.get::<_, i64>(2)?,
                "Event identity mismatch at sequence {seq}"
            );
            crate::model::present_kind(&mut v);
            v["seq"] = json!(seq);
            out.push(v);
        }
        if after.is_none() {
            out.reverse()
        }
        Ok(out)
    }

    pub fn root_ids(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .db
            .prepare_cached("SELECT id FROM heads WHERE root=id ORDER BY rowid")?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn head_revision(&self, root: &str, id: &str) -> Result<i64> {
        self.db
            .query_row(
                "SELECT revision FROM heads WHERE root=?1 AND id=?2",
                [root, id],
                |row| row.get(0),
            )
            .with_context(|| format!("Unknown record {id} in this investigation"))
    }

    // Decimal length and lexical order preserve the full u64 range without
    // SQLite's signed integer casts. Skip nonnumeric IDs from old imports.
    pub fn next_id(&self, root: &str) -> Result<String> {
        let mut stmt = self.db.prepare_cached(
            "SELECT substr(id,2) FROM heads WHERE root=?1 AND substr(id,1,2) GLOB '@[0-9]'
             ORDER BY length(ltrim(id,'@0')) DESC, ltrim(id,'@0') DESC",
        )?;
        let mut rows = stmt.query([root])?;
        while let Some(row) = rows.next()? {
            if let Ok(n) = row.get_ref(0)?.as_str()?.parse::<u64>() {
                let id = n.checked_add(1).context("Record ID limit reached")?;
                return Ok(format!("@{id}"));
            }
        }
        Ok("@1".into())
    }

    pub fn heads(&self, root: &str) -> Result<Vec<Record>> {
        self.head_records("h.root=?1", [root])
    }

    fn head_records(
        &self,
        filter: &'static str,
        args: impl rusqlite::Params,
    ) -> Result<Vec<Record>> {
        self.records(
            &format!(
                "SELECT r.root, r.id, r.revision, r.version, r.data
                 FROM heads h CROSS JOIN records r USING(root,id,revision)
                 WHERE {filter} ORDER BY r.rowid"
            ),
            args,
        )
    }

    /// Include proofs of the requested goal, then follow dependencies only
    /// forward. A premise's other proofs cannot affect the selected verdict.
    pub fn focused(&self, root: &str, id: &str) -> Result<Vec<Record>> {
        self.records(&dependency_sql(FOCUS, ""), params![root, id])
    }

    /// Labels leave versions unchanged. Validate direct links and keep the
    /// goal's proof verdict without visiting downstream consumers.
    pub fn for_metadata(&self, root: &str, id: &str) -> Result<Vec<Record>> {
        self.records(&dependency_sql(FOCUS, SUBJECT_LINKS), params![root, id])
    }

    /// Load the old graph needed to compute exactly which dependents become
    /// stale, plus prerequisites of added pins (including restored pins).
    pub fn for_change(&self, root: &str, id: &str, added: &[&str]) -> Result<Vec<Record>> {
        // Clearing the objective's proposition makes its frozen definitions
        // live again. Their own prerequisites must be present for validation.
        let sql = if root == id {
            dependency_sql(&format!("{CHANGE}{SUBJECT_LINKS}"), "")
        } else {
            dependency_sql(CHANGE, SUBJECT_LINKS)
        };
        self.records(&sql, params![root, id, serde_json::to_string(added)?])
    }

    /// Resolve links and their current prerequisites without loading unrelated
    /// records or alternative proofs of a linked statement.
    pub fn inputs(&self, root: &str, ids: &[&str]) -> Result<Vec<Record>> {
        if ids.is_empty() {
            return Ok(vec![]);
        }
        self.records(
            &dependency_sql("SELECT value FROM json_each(?2)", ""),
            params![root, serde_json::to_string(ids)?],
        )
    }

    fn records(&self, sql: &str, parameters: impl rusqlite::Params) -> Result<Vec<Record>> {
        let mut st = self.db.prepare_cached(sql)?;
        let mut rows = st.query(parameters)?;
        let mut records = Vec::new();
        while let Some(row) = rows.next()? {
            records.push(self.decode_record(row)?);
        }
        Ok(records)
    }

    // A correct blob hash alone cannot detect an object reference copied
    // from a different record, version or investigation.
    fn decode_record(&self, row: &Row<'_>) -> Result<Record> {
        let root = row.get_ref(0)?.as_str()?;
        let id = row.get_ref(1)?.as_str()?;
        let revision: i64 = row.get(2)?;
        let version: i64 = row.get(3)?;
        let record: Record = self
            .unpack(row.get_ref(4)?.as_str()?)
            .with_context(|| format!("Cannot read {id} revision {revision} in {root}"))?;
        ensure!(
            record.root == root
                && record.id == id
                && record.revision == revision
                && record.version == version,
            "Record identity mismatch for {id} revision {revision} in {root}"
        );
        Ok(record)
    }

    pub fn record(&self, root: &str, id: &str, rev: i64) -> Result<Record> {
        let mut st = self.db.prepare_cached(
            "SELECT root, id, revision, version, data FROM records
             WHERE root=?1 AND id=?2 AND revision=?3",
        )?;
        let mut rows = st.query(params![root, id, rev])?;
        self.decode_record(rows.next()?.context("No such revision")?)
    }
}
