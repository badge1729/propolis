//! Schema upgrades and crash recovery share a transaction. A failed upgrade
//! keeps both the previous schema version and the previous job states.
use super::Store;
use anyhow::{Context, Result, ensure};
use rusqlite::Connection;

pub(crate) const BASELINE: i64 = 6;
// Append one transactional step per schema change. Keep TABLES current for new databases.
type Upgrade = fn(&Connection) -> Result<()>;
const UPGRADES: &[Upgrade] = &[];
pub(crate) const SCHEMA_VERSION: i64 = BASELINE + UPGRADES.len() as i64;

const TABLES: &str = "
CREATE TABLE records(
  root TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL,
  version INTEGER NOT NULL, data TEXT NOT NULL,
  PRIMARY KEY(root,id,revision)
);
CREATE TABLE heads(
  root TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, area TEXT NOT NULL DEFAULT '', preview TEXT, objective TEXT, kind TEXT NOT NULL DEFAULT '',
  PRIMARY KEY(root,id), FOREIGN KEY(root,id,revision) REFERENCES records
);
CREATE TABLE events(
  seq INTEGER PRIMARY KEY AUTOINCREMENT, root TEXT NOT NULL, id TEXT NOT NULL,
  revision INTEGER NOT NULL, data TEXT NOT NULL
);
CREATE TABLE jobs(
  id TEXT PRIMARY KEY, root TEXT NOT NULL, subject TEXT NOT NULL,
  version INTEGER NOT NULL, lane TEXT NOT NULL, status TEXT NOT NULL,
  metadata TEXT NOT NULL, request TEXT NOT NULL, result TEXT
);
CREATE TABLE attachments(hash TEXT PRIMARY KEY, bytes BLOB NOT NULL);
CREATE TABLE head_inputs(
  root TEXT NOT NULL, subject TEXT NOT NULL, input TEXT NOT NULL,
  verdict INTEGER NOT NULL,
  PRIMARY KEY(root,subject,input,verdict),
  FOREIGN KEY(root,subject) REFERENCES heads(root,id)
) WITHOUT ROWID;
CREATE TABLE sealed(
  root TEXT NOT NULL, version INTEGER NOT NULL, objective_hash TEXT,
  PRIMARY KEY(root,version)
) WITHOUT ROWID;
CREATE INDEX by_objective ON heads(objective) WHERE id=root;
CREATE INDEX dependents ON head_inputs(root,input,verdict);
CREATE INDEX heads_by_kind ON heads(root,kind,id);
CREATE INDEX heads_by_area ON heads(root,area,id);
CREATE INDEX lean_runs ON jobs(json_extract(metadata,'$.epoch'),root)
    WHERE lane='lean' AND json_extract(metadata,'$.scratch') IS NOT 1;
CREATE INDEX root_heads ON heads(root,id,revision) WHERE id=root;
CREATE INDEX numbered_heads ON heads(root, length(ltrim(id,'@0')), ltrim(id,'@0'))
    WHERE substr(id,1,2) GLOB '@[0-9]';
CREATE INDEX activity ON events(root,seq);
CREATE INDEX jobs_queue ON jobs(lane,status);
CREATE INDEX jobs_subject ON jobs(root,subject,version);
CREATE INDEX pending_jobs ON jobs(root) WHERE status IN ('queued','starting','running');
CREATE INDEX certify_attempts ON jobs(
    root,subject,version,json_extract(metadata,'$.epoch'),json_extract(metadata,'$.environment')
) WHERE lane='lean' AND json_extract(metadata,'$.scratch') IS NOT 1
    AND json_extract(metadata,'$.mode')='certify';";

fn definitions(db: &Connection) -> Result<Vec<String>> {
    let mut query = db.prepare("SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL AND name NOT GLOB 'sqlite_*' ORDER BY name")?;
    Ok(query
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

pub(super) fn validate(db: &Connection) -> Result<()> {
    let baseline = Connection::open_in_memory()?;
    baseline.execute_batch(TABLES)?;
    ensure!(
        definitions(db)? == definitions(&baseline)?,
        "Unexpected workspace schema"
    );
    Ok(())
}

impl Store {
    pub(super) fn initialize(&self) -> Result<()> {
        self.initialize_with(UPGRADES)
    }

    fn initialize_with(&self, upgrades: &[Upgrade]) -> Result<()> {
        let current = BASELINE + upgrades.len() as i64;
        let version: i64 = self.db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(
            version <= current,
            "This workspace requires a newer Propolis"
        );
        if version == 0 {
            ensure!(
                !self.db.prepare("SELECT 1 FROM sqlite_schema")?.exists([])?,
                "Refusing to initialize a nonempty unversioned database"
            );
        } else {
            ensure!(
                version >= BASELINE,
                "Unsupported workspace schema {version}. Propolis supports workspaces from v0.5.0 onward."
            );
            if version == current {
                validate(&self.db)?;
            }
        }
        let recovery = if (BASELINE..current).contains(&version)
            && let Some(file) = self.db.path().filter(|s| !s.is_empty())
        {
            // Keep a consistent pre-upgrade image, including committed WAL data.
            let home = std::path::Path::new(file)
                .parent()
                .context("Missing workspace parent directory")?;
            Some(crate::portable::before_migration(
                home.parent().context("Missing project")?,
                version,
                &self.db,
            )?)
        } else {
            None
        };
        self.db.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;",
        )?;
        let tx = self.transaction()?;
        if version == 0 {
            tx.execute_batch(TABLES)?;
        }
        if version > 0 && version < current {
            for upgrade in &upgrades[(version - BASELINE) as usize..] {
                upgrade(&tx)?;
            }
            validate(&tx)?;
            let integrity: String = tx.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
            ensure!(
                integrity == "ok" && !tx.prepare("PRAGMA foreign_key_check")?.exists([])?,
                "Workspace migration failed integrity checks"
            );
        }
        self.interrupt_pending_jobs()?;
        if version < current {
            tx.pragma_update(None, "user_version", current)?;
        }
        // Failed migrations discard their temporary image. Keep a backup
        // before committing so a filesystem failure can still roll back.
        if let Some(backup) = recovery {
            let _ = backup.keep();
        }
        tx.commit()?;
        Ok(())
    }
}

#[test]
fn upgrades_are_atomic_and_recover_the_matching_project() -> Result<()> {
    use std::fs;
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("project");
    let store = Store::open(&dir, false)?;
    let source = dir.join("Claim.lean");
    fs::write(&source, "original")?;
    let fail: Upgrade = |db| {
        db.execute_batch("DROP TABLE sealed")?;
        anyhow::bail!("interrupted")
    };
    let mut steps = UPGRADES.to_vec();
    steps.push(fail);
    assert!(
        store
            .initialize_with(&steps)
            .unwrap_err()
            .to_string()
            .contains("interrupted")
    );
    validate(&store.db)?;
    assert!(crate::portable::compatible(&dir, SCHEMA_VERSION)?);
    steps.pop();
    steps.push(|_| Ok(()));
    store.initialize_with(&steps)?;
    drop(store);
    fs::write(&source, "newer")?;
    fs::write(dir.join("Extra.lean"), "new file")?;
    let home = dir.join(".propolis");
    let images = fs::read_dir(&home)?
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("before-schema-")
        })
        .collect::<Vec<_>>();
    assert_eq!(images.len(), 1);
    fs::create_dir(home.join(format!("before-schema-{SCHEMA_VERSION}-broken")))?;
    let copy = crate::portable::rollback_copy(&dir, SCHEMA_VERSION)?.unwrap();
    assert_eq!(
        fs::read_to_string(copy.path().join("Claim.lean"))?,
        "original"
    );
    assert!(!copy.path().join("Extra.lean").exists());
    Store::open(copy.path(), false)?;
    fs::write(images[0].path().join("Claim.lean"), "damaged")?;
    assert!(crate::portable::rollback_copy(&dir, SCHEMA_VERSION).is_err());
    assert_eq!(fs::read_to_string(source)?, "newer");
    Ok(())
}
