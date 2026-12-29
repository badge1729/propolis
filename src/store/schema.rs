//! Schema upgrades and crash recovery share a transaction. A failed upgrade
//! keeps both the previous schema version and the previous job states.
use super::Store;
use anyhow::{Result, ensure};
use std::collections::HashMap;

pub(super) const SCHEMA_VERSION: i64 = 2;

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS records(
  root TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL,
  version INTEGER NOT NULL, data TEXT NOT NULL,
  PRIMARY KEY(root,id,revision)
);
CREATE TABLE IF NOT EXISTS heads(
  root TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL,
  PRIMARY KEY(root,id), FOREIGN KEY(root,id,revision) REFERENCES records
);
CREATE TABLE IF NOT EXISTS events(
  seq INTEGER PRIMARY KEY AUTOINCREMENT, root TEXT NOT NULL, id TEXT NOT NULL,
  revision INTEGER NOT NULL, data TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS jobs(
  id TEXT PRIMARY KEY, root TEXT NOT NULL, subject TEXT NOT NULL,
  version INTEGER NOT NULL, lane TEXT NOT NULL, status TEXT NOT NULL,
  metadata TEXT NOT NULL, request TEXT NOT NULL, result TEXT
);
CREATE TABLE IF NOT EXISTS attachments(hash TEXT PRIMARY KEY, bytes BLOB NOT NULL);";

// Only the subject must exist at insertion time. The importer can insert
// the original problem before the definitions that it refers to.
const VERSION_TWO: &str = "
CREATE TABLE head_inputs(
  root TEXT NOT NULL, subject TEXT NOT NULL, input TEXT NOT NULL,
  verdict INTEGER NOT NULL,
  PRIMARY KEY(root,subject,input,verdict),
  FOREIGN KEY(root,subject) REFERENCES heads(root,id)
) WITHOUT ROWID;
CREATE INDEX proofs_by_goal ON head_inputs(root,input) WHERE verdict=1;
CREATE TABLE sealed(
  root TEXT NOT NULL, version INTEGER NOT NULL,
  PRIMARY KEY(root,version)
) WITHOUT ROWID;";

const INDEXES: &str = "
CREATE INDEX IF NOT EXISTS root_heads ON heads(root,id,revision) WHERE id=root;
CREATE INDEX IF NOT EXISTS numbered_heads ON heads(root, length(ltrim(id,'@0')), ltrim(id,'@0'))
    WHERE substr(id,1,2) GLOB '@[0-9]';
CREATE INDEX IF NOT EXISTS activity ON events(root,seq);
CREATE INDEX IF NOT EXISTS jobs_queue ON jobs(lane,status);
CREATE INDEX IF NOT EXISTS jobs_subject ON jobs(root,subject,version);
CREATE INDEX IF NOT EXISTS pending_jobs ON jobs(root) WHERE status IN ('queued','starting','running');
CREATE INDEX IF NOT EXISTS certificates ON jobs(
    root,subject,version,json_extract(metadata,'$.epoch'),json_extract(metadata,'$.environment')
) WHERE lane='lean' AND status='finished'
    AND json_extract(metadata,'$.mode')='certify'
    AND json_extract(metadata,'$.outcome')='checked';";

impl Store {
    pub(super) fn initialize(&self) -> Result<()> {
        let version: i64 = self.db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(
            version <= SCHEMA_VERSION,
            "This workspace requires a newer Propolis"
        );
        ensure!(version >= 0, "Invalid workspace schema version {version}");
        self.db.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;",
        )?;
        let tx = self.transaction()?;
        if version == 0 {
            tx.execute_batch(TABLES)?;
        }
        if version < 2 {
            tx.execute_batch(VERSION_TWO)?;
            self.migrate_heads()?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        // Never replace a missing table in an existing workspace with an
        // empty one. That could silently lose history or unlock an objective.
        let mut exists = tx
            .prepare("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)")?;
        for table in [
            "records",
            "heads",
            "events",
            "jobs",
            "attachments",
            "head_inputs",
            "sealed",
        ] {
            let present: bool = exists.query_row([table], |row| row.get(0))?;
            ensure!(present, "Missing workspace table {table}");
        }
        drop(exists);
        tx.execute_batch(INDEXES)?;
        self.interrupt_pending_jobs()?;
        tx.commit()?;
        Ok(())
    }

    fn migrate_heads(&self) -> Result<()> {
        // Stream even large heads one at a time. A broken object must stop
        // the migration instead of dropping all links to that record.
        let mut objectives = HashMap::new();
        let mut heads = self.db.prepare(
            "SELECT r.root, r.id, r.revision, r.version, r.data
             FROM heads h LEFT JOIN records r USING(root,id,revision)",
        )?;
        let mut rows = heads.query([])?;
        while let Some(row) = rows.next()? {
            let r = self.decode_record(row)?;
            self.index_inputs(&r)?;
            if r.kind == "problem" && !r.formal.trim().is_empty() {
                objectives.insert(r.root, r.version);
            }
        }
        self.migrate_seals(objectives)
    }

    // Schema 1 had no objectiveVersion on a job. Inspect the exact checked
    // revision since a proof may now address a different statement.
    fn migrate_seals(&self, mut objectives: HashMap<String, i64>) -> Result<()> {
        let mut checked = self.db.prepare(
            "SELECT r.root, r.id, r.revision, r.version, r.data
             FROM jobs j JOIN records r
               ON r.root=j.root AND r.id=j.subject AND r.version=j.version
              AND r.revision=json_extract(j.metadata,'$.revision')
             WHERE j.lane='lean' AND j.status='finished' AND j.result IS NOT NULL
               AND json_extract(j.metadata,'$.outcome')='checked'",
        )?;
        let mut rows = checked.query([])?;
        while !objectives.is_empty()
            && let Some(row) = rows.next()?
        {
            let root = row.get_ref(0)?.as_str()?;
            let Some(&version) = objectives.get(root) else {
                continue;
            };
            let r = self.decode_record(row)?;
            if r.kind == "proof"
                && r.refs("requires").next().is_none()
                && r.target()
                    .is_some_and(|l| l.id == root && l.version == version)
            {
                self.seal(root, version)?;
                objectives.remove(root);
            }
        }
        Ok(())
    }
}
