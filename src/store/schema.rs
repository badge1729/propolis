//! Schema upgrades and crash recovery share a transaction. A failed upgrade
//! keeps both the previous schema version and the previous job states.
use super::Store;
use anyhow::{Context, Result, ensure};
use rusqlite::{
    Connection, OpenFlags,
    backup::{Backup, StepResult},
};
use std::path::Path;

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

// Called only for private, newly created databases. Keep file creation in
// rollback-journal mode until the complete file has its permanent name.
pub(super) fn create(db: &Connection) -> Result<()> {
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;")?;
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(TABLES)?;
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.commit()?;
    Ok(())
}

fn stored_version(db: &Connection) -> Result<i64> {
    let version = db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?;
    ensure!(
        version >= BASELINE,
        "Unsupported workspace schema {version}. Propolis supports workspaces from v0.5.0 onward."
    );
    Ok(version)
}

pub(super) fn check_integrity(db: &Connection) -> Result<()> {
    let integrity: String = db.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    ensure!(
        integrity == "ok",
        "SQLite integrity check failed: {integrity}"
    );
    ensure!(
        !db.prepare("PRAGMA foreign_key_check")?.exists([])?,
        "Broken database reference"
    );
    Ok(())
}

// A version marker alone cannot establish compatibility. Validate the layout
// we know, but let rollback identify a newer database without opening it for writes.
fn inspect_schema(db: &Connection, current: i64) -> Result<i64> {
    let version = stored_version(db)?;
    if version == current {
        validate(db)?;
    }
    Ok(version)
}

fn check_schema(db: &Connection, current: i64) -> Result<i64> {
    let version = inspect_schema(db, current)?;
    ensure!(
        version <= current,
        "This workspace requires a newer Propolis"
    );
    if version < current {
        // Check old data before any migration can rebuild or discard a table.
        check_integrity(db)?;
    }
    Ok(version)
}

fn backup(db: &Connection, dest: &Path) -> Result<Connection> {
    let mut copy = super::connect(
        dest,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )?;
    {
        let backup = Backup::new(db, &mut copy)?;
        loop {
            match backup.step(100)? {
                StepResult::More => continue,
                StepResult::Done => break,
                _ => anyhow::bail!("Workspace backup is busy. Retry the snapshot."),
            }
        }
    }
    Ok(copy)
}

fn migrate(db: &Connection, from: i64, upgrades: &[Upgrade]) -> Result<()> {
    for upgrade in &upgrades[(from - BASELINE) as usize..] {
        upgrade(db)?;
    }
    validate(db)?;
    check_integrity(db)?;
    db.pragma_update(None, "user_version", BASELINE + upgrades.len() as i64)?;
    Ok(())
}

impl Store {
    /// Check the same layout used by open without creating or upgrading it.
    pub(crate) fn check_layout(project: &Path) -> Result<bool> {
        let Some(store) = Self::read_only(project)? else {
            return Ok(false);
        };
        check_schema(&store.db, SCHEMA_VERSION)?;
        Ok(true)
    }

    pub(crate) fn schema_version(project: &Path) -> Result<Option<i64>> {
        Self::read_only(project)?
            .map(|store| inspect_schema(&store.db, SCHEMA_VERSION))
            .transpose()
    }

    pub(crate) fn check_recovery(project: &Path, expected: i64) -> Result<()> {
        let store = Self::read_only(project)?.context("Missing recovery database")?;
        ensure!(
            inspect_schema(&store.db, SCHEMA_VERSION)? == expected,
            "Recovery image has the wrong schema"
        );
        check_integrity(&store.db)
    }

    pub(crate) fn snapshot(project: &Path, dest: &Path) -> Result<()> {
        Self::snapshot_with(project, dest, UPGRADES)
    }

    pub(crate) fn history_digest(project: &Path) -> Result<String> {
        Self::history_digest_with(project, UPGRADES)
    }

    // Keep the old layout intact for the candidate. Only a historical
    // database needs the archive writer's private migration step.
    fn history_digest_with(project: &Path, upgrades: &[Upgrade]) -> Result<String> {
        let source = Self::read_only(project)?.context("Missing workspace database")?;
        let current = BASELINE + upgrades.len() as i64;
        if stored_version(&source.db)? == current {
            return source.digest_snapshot();
        }
        let scratch = tempfile::tempdir()?;
        let db = source.copy_current(&scratch.path().join("history.db"), upgrades)?;
        Self {
            db,
            storage: super::Storage::Snapshot,
        }
        .digest_snapshot()
    }

    fn snapshot_with(project: &Path, dest: &Path, upgrades: &[Upgrade]) -> Result<()> {
        let source = Self::read_only(project)?.context("Missing workspace database")?;
        source.copy_current(dest, upgrades).map(drop)
    }

    fn copy_current(self, dest: &Path, upgrades: &[Upgrade]) -> Result<Connection> {
        let current = BASELINE + upgrades.len() as i64;
        let from = check_schema(&self.db, current)?;
        let mut copy = backup(&self.db, dest)?;
        drop(self);
        if from < current {
            copy.execute_batch("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF;")?;
            let tx = copy.transaction()?;
            migrate(&tx, from, upgrades)?;
            tx.commit()?;
        }
        Ok(copy)
    }

    pub(super) fn initialize(&self, project: &Path) -> Result<()> {
        self.initialize_with(project, UPGRADES)
    }

    fn initialize_with(&self, project: &Path, upgrades: &[Upgrade]) -> Result<()> {
        // SQLITE_OPEN_READWRITE can fall back to read-only on permission errors.
        ensure!(
            !self.db.is_readonly(rusqlite::MAIN_DB)?,
            "Workspace database is read-only"
        );
        let current = BASELINE + upgrades.len() as i64;
        let version = check_schema(&self.db, current)?;
        let recovery = if version < current {
            // Use the original OS path. SQLite's UTF-8 filename can be absent
            // for a persistent Unix project, which must still get a backup.
            Some(crate::portable::before_migration(
                project,
                version,
                |dest| backup(&self.db, dest).map(drop),
            )?)
        } else {
            None
        };
        let mode: String = self
            .db
            .query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        ensure!(mode == "wal", "Workspace requires SQLite WAL mode");
        self.db
            .execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;")?;
        let tx = self.transaction()?;
        if version < current {
            migrate(&tx, version, upgrades)?;
        }
        self.interrupt_pending_jobs()?;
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
fn initialization_requires_writable_wal_storage() -> Result<()> {
    let project = tempfile::tempdir()?;
    let writer = Store::open(project.path(), false)?;
    let mode: String = writer
        .db
        .pragma_query_value(None, "journal_mode", |r| r.get(0))?;
    assert_eq!(mode, "wal");
    let reader = Store::observer(project.path())?;
    let error = reader.initialize(project.path()).unwrap_err();
    assert!(error.to_string().contains("read-only"));
    Ok(())
}

#[test]
fn snapshot_migrates_a_private_copy_without_opening_the_source_for_writes() -> Result<()> {
    let project = tempfile::tempdir()?;
    let source = Store::open(project.path(), false)?;
    source.db.execute_batch("CREATE TABLE legacy (data TEXT)")?;
    let copy = project.path().join("snapshot.db");
    assert!(Store::check_layout(project.path()).is_err());
    assert!(crate::portable::compatible(project.path(), SCHEMA_VERSION).is_err());
    assert!(Store::check_recovery(project.path(), SCHEMA_VERSION).is_err());
    assert!(Store::snapshot(project.path(), &copy).is_err());
    assert!(!copy.exists());
    let mut steps = UPGRADES.to_vec();
    steps.push(|db| {
        db.execute_batch("DROP TABLE legacy")?;
        Ok(())
    });
    Store::snapshot_with(project.path(), &copy, &steps)?;
    let snapshot = Connection::open(copy)?;
    validate(&snapshot)?;
    assert_eq!(stored_version(&snapshot)?, SCHEMA_VERSION + 1);
    assert_eq!(stored_version(&source.db)?, SCHEMA_VERSION);
    source.db.prepare("SELECT data FROM legacy")?;
    Ok(())
}

#[test]
fn migration_cannot_hide_a_broken_reference() -> Result<()> {
    let project = tempfile::tempdir()?;
    let source = Store::open(project.path(), false)?;
    source.db.execute_batch(
        "PRAGMA foreign_keys=OFF;
         INSERT INTO heads(root,id,revision) VALUES('lost','lost',1);
         PRAGMA foreign_keys=ON;",
    )?;
    let mut steps = UPGRADES.to_vec();
    steps.push(|db| {
        db.execute("DELETE FROM heads", [])?;
        Ok(())
    });
    let copy = project.path().join("snapshot.db");
    assert!(Store::snapshot_with(project.path(), &copy, &steps).is_err());
    assert!(!copy.exists());
    assert!(source.initialize_with(project.path(), &steps).is_err());
    assert_eq!(source.head_revision("lost", "lost")?, 1);
    assert_eq!(stored_version(&source.db)?, SCHEMA_VERSION);
    Ok(())
}

#[cfg(unix)]
#[test]
fn non_unicode_projects_still_require_a_recovery_image() -> Result<()> {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let tmp = tempfile::tempdir()?;
    let project = tmp.path().join(OsStr::from_bytes(b"project-\xff"));
    let store = Store::open(&project, false)?;
    assert!(store.persistent() && Store::observer(&project)?.persistent());
    let mut steps = UPGRADES.to_vec();
    steps.push(|_| Ok(()));
    store.initialize_with(&project, &steps)?;
    drop(store);
    let copy = crate::portable::rollback_copy(&project, SCHEMA_VERSION)?
        .context("Missing recovery image")?;
    assert!(Store::check_layout(copy.path())?);
    Ok(())
}

#[test]
fn upgrades_are_atomic_and_recover_the_matching_project() -> Result<()> {
    use std::fs;
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("project");
    crate::portable::restore(Path::new("tests/fixtures/evidence-v2.prop"), &dir)?;
    let before = Store::history_digest(&dir)?;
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
            .initialize_with(&dir, &steps)
            .unwrap_err()
            .to_string()
            .contains("interrupted")
    );
    validate(&store.db)?;
    assert!(crate::portable::compatible(&dir, SCHEMA_VERSION)?);
    steps.pop();
    steps.push(|_| Ok(()));
    store.initialize_with(&dir, &steps)?;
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
    // Simulate the outgoing reader and the actual baseline reader using
    // the same recovery image. Neither may migrate it for the other.
    assert_eq!(Store::history_digest_with(copy.path(), &steps)?, before);
    assert_eq!(Store::schema_version(copy.path())?, Some(SCHEMA_VERSION));
    assert_eq!(Store::history_digest(copy.path())?, before);
    Store::open(copy.path(), false)?;
    let manifest = images[0].path().join("manifest.json");
    let saved = fs::read_to_string(&manifest)?;
    fs::write(
        &manifest,
        saved.replacen('{', r#"{"Claim.lean":"ignored","#, 1),
    )?;
    assert!(crate::portable::rollback_copy(&dir, SCHEMA_VERSION).is_err());
    fs::write(&manifest, saved)?;
    fs::write(images[0].path().join("Claim.lean"), "damaged")?;
    assert!(crate::portable::rollback_copy(&dir, SCHEMA_VERSION).is_err());
    assert_eq!(fs::read_to_string(source)?, "newer");
    Ok(())
}
