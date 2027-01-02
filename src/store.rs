//! Only the service has a write handle. Records, jobs and objects commit together.
mod audit;
pub(crate) use audit::Audit;

// Extra historical fields survive export but never participate in navigation
// or scheduling. The v2 adapter defines the portable event envelope.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub(crate) struct Event {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
    #[serde(flatten)]
    pub data: Activity,
}

impl std::ops::Deref for Event {
    type Target = Activity;
    fn deref(&self) -> &Activity {
        &self.data
    }
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub(crate) struct Activity {
    pub agent: Option<String>,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    pub kind: String,
    pub revision: i64,
    pub root: String,
    pub status: String,
    pub title: Option<String>,
    pub updated: Option<String>,
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, Value>,
}
impl Activity {
    // Feeds, session summaries and audits use the same first four columns.
    fn from_row(root: &str, row: &Row<'_>) -> Result<(i64, Self)> {
        let seq: i64 = row.get(0)?;
        let data: Self = serde_json::from_str(row.get_ref(3)?.as_str()?)?;
        ensure!(
            data.root == root
                && data.id == row.get_ref(1)?.as_str()?
                && data.revision == row.get::<_, i64>(2)?
                && seq > 0
                && !data.extra.contains_key("seq"),
            "Event identity mismatch at sequence {seq}"
        );
        Ok((seq, data))
    }
}

impl Event {
    fn from_row(root: &str, row: &Row<'_>) -> Result<Self> {
        let (seq, mut data) = Activity::from_row(root, row)?;
        data.kind = crate::model::primitive(&data.kind).to_owned();
        Ok(Self {
            seq: Some(seq),
            data,
        })
    }

    pub fn read_request(&self) -> Value {
        if let Some(job) = &self.job {
            return json!({"op":"job","root":self.root,"job":job});
        }
        json!({"op":"read","root":self.root,"id":self.id,"revision":self.revision})
    }
}

mod catalog;
pub(crate) use catalog::{Investigation, Roots};
mod jobs;
pub(crate) use jobs::{Attempt, Job, JobLink, Lane, Outcome, Phase, WorkerResult};
mod objective;
mod objects;
mod observe;
pub(crate) use observe::SessionRoot;
mod projection;
mod research;
pub(crate) use research::{InputSize, check_size as check_entry_size};
mod schema;
pub(crate) use schema::{BASELINE, SCHEMA_VERSION};
#[cfg(test)]
mod tests;

use crate::{Kind, Record, digest};
use anyhow::{Context, Result, ensure};
use fs2::FileExt;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, config::DbConfig, params};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    path::Path,
};

pub(crate) const DB: &str = ".propolis/workspace.sqlite3";

const FOCUS: &str = "
    SELECT ?2 UNION
    SELECT subject FROM head_inputs WHERE root=?1 AND input=?2 AND verdict=1";

// Validation also needs direct non-material references. Read only the
// subject's links. Never walk chains of soft references.
const SUBJECT_LINKS: &str = "
    UNION SELECT input FROM head_inputs WHERE root=?1 AND subject=?2";

// Changing a version can affect every material dependent, including proofs
// of that statement. New links do not invalidate their unrelated users.
const CHANGE: &str = "
    WITH RECURSIVE affected(id) AS (
        SELECT ?2
        UNION
        SELECT i.subject FROM affected a CROSS JOIN head_inputs i
          ON i.root=?1 AND i.input=a.id AND i.verdict>=0
    )
    SELECT id FROM affected
    UNION SELECT value FROM json_each(?3)";

// UNION deduplicates shared inputs and terminates cycles. Use the selected
// IDs to drive both indexed lookups, preserving the same order as heads().
fn selection(seed: &str) -> String {
    format!(
        "selected(id) AS (
            {seed}
            UNION SELECT i.input FROM selected s CROSS JOIN head_inputs i
                ON i.root=?1 AND i.subject=s.id AND i.verdict>=0
        )"
    )
}

fn dependency_sql(seed: &str, links: &str) -> String {
    let inputs = selection(seed);
    format!(
        "WITH RECURSIVE {inputs}
             SELECT r.root, r.id, r.revision, r.version, r.data
             FROM (SELECT id FROM selected {links}) s
             CROSS JOIN heads h ON h.root=?1 AND h.id=s.id
             CROSS JOIN records r ON r.root=h.root AND r.id=h.id AND r.revision=h.revision
             ORDER BY r.rowid"
    )
}

pub(crate) struct Store {
    db: Connection,
    storage: Storage,
}

enum Storage {
    Memory,
    Snapshot,
    Writer { _lock: File },
}

// One path policy for live work, readers and the backup destination. SQLite's
// default Windows VFS has a separate limit on the length of the UTF-8 path.
fn connect(path: &Path, flags: OpenFlags) -> Result<Connection> {
    #[cfg(windows)]
    if let std::borrow::Cow::Owned(long) = crate::local::native_target(path)? {
        return Ok(Connection::open_with_flags_and_vfs(
            long,
            flags,
            "win32-longpath",
        )?);
    }
    Ok(Connection::open_with_flags(path, flags)?)
}

impl Store {
    pub(crate) fn persistent(&self) -> bool {
        !matches!(self.storage, Storage::Memory)
    }

    // Opening a project and preflighting an update must agree on whether
    // this is a new workspace or a damaged one with recoverable history.
    pub(crate) fn database_exists(project: &Path) -> Result<bool> {
        const SIDECARS: [&str; 3] = [
            "workspace.sqlite3-wal",
            "workspace.sqlite3-shm",
            "workspace.sqlite3-journal",
        ];
        let dir = project.join(".propolis");
        if !crate::local::directory(&dir)? {
            return Ok(false);
        }
        if let Some(file) = crate::local::file(&project.join(DB))? {
            ensure!(
                file.len() != 0,
                "Workspace database is empty. Restore a backup in a new directory."
            );
            // SQLite opens these alongside the database, even on a read.
            for name in SIDECARS {
                crate::local::file(&dir.join(name))?;
            }
            return Ok(true);
        }
        for entry in fs::read_dir(dir)? {
            let name = entry?.file_name().to_string_lossy().to_ascii_lowercase();
            ensure!(
                !name.starts_with("before-schema-") && !SIDECARS.contains(&name.as_str()),
                "Workspace database is missing but recovery files remain. Restore a backup in a new directory."
            );
        }
        Ok(false)
    }

    pub fn open(project: &Path, memory: bool) -> Result<Self> {
        if memory {
            let db = Connection::open_in_memory()?;
            schema::create(&db)?;
            return Ok(Self {
                db,
                storage: Storage::Memory,
            });
        }
        let lock = crate::local::lockfile(project, "writer.lock")?;
        lock.try_lock_exclusive()
            .context("Workspace already open. Connect to the running service.")?;
        let path = project.join(DB);
        if !Self::database_exists(project)? {
            let path = crate::local::native_target(&path)?;
            let dir = path.parent().context("Missing workspace directory")?;
            match File::create_new(dir.join(".gitignore")) {
                Ok(mut file) => std::io::Write::write_all(&mut file, b"*\n")?,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
            // A crash before publication leaves only an unrelated temporary file.
            // Never create or initialize an empty database at the live path.
            let staged = tempfile::NamedTempFile::new_in(dir)?;
            schema::create(&connect(staged.path(), OpenFlags::SQLITE_OPEN_READ_WRITE)?)?;
            staged.persist_noclobber(path)?;
        }
        let db = connect(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        // Dropping the last writer normally checkpoints and removes the WAL.
        // A failed open must leave that recovery image to a compatible writer.
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
        let store = Self {
            db,
            storage: Storage::Writer { _lock: lock },
        };
        store.initialize(project)?;
        store
            .db
            .set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, false)?;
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

    fn seal(&self, root: &str, version: i64, hash: &str) -> Result<()> {
        ensure!(
            hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid Lean objective identity"
        );
        self.db.execute(
            "INSERT INTO sealed(root,version,objective_hash) VALUES(?1,?2,?3)
             ON CONFLICT(root,version) DO NOTHING",
            params![root, version, hash],
        )?;
        self.verify_objective(root, version, hash)
    }

    pub fn verify_objective(&self, root: &str, version: i64, hash: &str) -> Result<()> {
        let expected: String = self
            .db
            .query_row(
                "SELECT objective_hash FROM sealed WHERE root=?1 AND version=?2",
                params![root, version],
                |row| row.get(0),
            )
            .context("Missing objective seal")?;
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
            self.insert_revision(r)?;
            self.event(Activity {
                root: r.root.clone(),
                id: r.id.clone(),
                revision: r.revision,
                agent: Some(r.agent.clone()),
                status: action.into(),
                kind: r.kind().storage_name().into(),
                title: Some(r.title.clone()),
                updated: Some(r.updated.clone()),
                job: None,
                extra: Default::default(),
            })
        })
    }

    // Imports preserve the original event stream instead of emitting new edits.
    fn insert_revision(&self, r: &Record) -> Result<()> {
        let data = serde_json::to_string(r)?;
        research::check_size(data.len() + "{\"revision\":}\n".len())?;
        let data = self.packed(data)?;
        self.db.execute(
            "INSERT INTO records(root,id,revision,version,data) VALUES(?1,?2,?3,?4,?5)",
            params![r.root, r.id, r.revision, r.version, data],
        )?;
        self.advance_head(r, &data)?;
        self.index_inputs(r)
    }

    fn advance_head(&self, r: &Record, data: &str) -> Result<()> {
        let preview = Self::preview(r, data)?;
        let objective = (r.id == r.root).then(|| r.title.trim());
        if r.revision == 1 {
            self.db.execute(
                "INSERT INTO heads(root,id,revision,area,preview,objective,kind) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![r.root, r.id, r.revision, r.area, preview, objective, r.kind().as_str()],
            )?;
        } else {
            let changed = self.db.execute(
                "UPDATE heads SET revision=?3, area=?4, preview=?5, objective=?6, kind=?7
                 WHERE root=?1 AND id=?2 AND revision=?3-1",
                params![
                    r.root,
                    r.id,
                    r.revision,
                    r.area,
                    preview,
                    objective,
                    r.kind().as_str()
                ],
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
        for (link, verdict) in r.indexed_links() {
            insert.execute(params![r.root, r.id, link.id, verdict])?;
        }
        Ok(())
    }

    fn event(&self, event: Activity) -> Result<()> {
        self.db.execute(
            "INSERT INTO events(root,id,revision,data) VALUES(?1,?2,?3,?4)",
            params![
                event.root,
                event.id,
                event.revision,
                serde_json::to_string(&event)?
            ],
        )?;
        Ok(())
    }

    pub fn events(&self, root: &str, after: Option<i64>, limit: i64) -> Result<Vec<Event>> {
        let order = if after.is_some() { "ASC" } else { "DESC" };
        let mut st = self.db.prepare_cached(&format!(
            "SELECT seq,id,revision,data FROM events
             WHERE root=?1 AND seq>?2 ORDER BY seq {order} LIMIT ?3"
        ))?;
        let mut rows = st.query(params![root, after.unwrap_or(0), limit])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(Event::from_row(root, row)?);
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
            .optional()?
            .ok_or_else(|| crate::Failure::missing(root, id))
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

    /// Validate the subject and its links. The reply reads any competing
    /// proofs needed for the goal's verdict separately after commit.
    pub fn for_metadata(&self, root: &str, id: &str) -> Result<Vec<Record>> {
        self.records(
            &dependency_sql("SELECT ?2", SUBJECT_LINKS),
            params![root, id],
        )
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
