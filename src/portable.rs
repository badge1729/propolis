//! Portable project snapshots. No worker starts on inspect or restore.
use crate::{
    Workspace, lean,
    process::{Deadline, Phase},
    store::Store,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
use tempfile::TempDir;
use walkdir::WalkDir;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};
mod doctor;
pub use doctor::diagnose;
mod verify;
pub use verify::verify;

const DB: &str = ".propolis/workspace.sqlite3";
const LIMIT: u64 = 16 << 30;
const MAX_FILES: usize = 50000;
const RESEARCH: &str = "research.jsonl";
const WRITE_VERSION: u32 = 2;
const MANIFEST: &str = "manifest.json";

#[derive(serde::Serialize, serde::Deserialize)]
struct Manifest {
    format: String,
    version: u32,
    propolis: String,
    #[serde(deserialize_with = "inventory")]
    files: BTreeMap<String, String>,
}

// A normal map decoder silently keeps only the last value for duplicate keys.
fn inventory<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    use serde::de::{Error, MapAccess, Visitor};
    struct Inventory;
    impl<'de> Visitor<'de> for Inventory {
        type Value = BTreeMap<String, String>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a unique digest per archive file")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut files = BTreeMap::new();
            while let Some((name, hash)) = map.next_entry()? {
                if files.len() == MAX_FILES || files.insert(name, hash).is_some() {
                    return Err(M::Error::custom("Duplicate or excess manifest entry"));
                }
            }
            Ok(files)
        }
    }
    de.deserialize_map(Inventory)
}

#[derive(serde::Serialize)]
struct Summary {
    #[serde(flatten)]
    audit: crate::store::Audit,
    #[serde(flatten)]
    archive: Option<ArchiveInfo>,
    publications: Vec<Value>,
}
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveInfo {
    files: usize,
    version: u32,
    created_by: String,
    inventory: Vec<String>,
    verification: &'static str,
    notice: &'static str,
}
impl Summary {
    fn check(dir: &Path, archive: Option<ArchiveInfo>) -> Result<Self> {
        Ok(Self {
            audit: Store::audit(dir)?,
            archive,
            publications: verify::publications(dir)?,
        })
    }
}

fn allowed(path: &str) -> bool {
    if let Some(asset) = path.strip_prefix("propolis-assets/") {
        return asset.split('/').all(|part| {
            !part.starts_with('.') && !matches!(part, "node_modules" | "target" | "build")
        });
    }
    if path == RESEARCH
        || matches!(
            path,
            "lean-toolchain" | "lakefile.toml" | "lake-manifest.json"
        )
    {
        return true;
    }
    if let Some(rest) = path.strip_prefix("dist/propolis/") {
        return rest.split_once('/').is_some_and(|(dir, name)| {
            !dir.starts_with('.')
                && (matches!(name, "Proof.json" | "verification/Receipt.json")
                    || [false, true].into_iter().any(|palomar| {
                        crate::publication::artifacts(palomar).any(|file| file == name)
                    }))
        });
    }
    path.ends_with(".lean")
        && !path.split('/').any(|s| {
            s.starts_with('.') || matches!(s, "dist" | "node_modules" | "build" | "target")
        })
}
fn valid(path: &str) -> bool {
    path.len() <= 1024
        && allowed(path)
        && path.split('/').all(|s| {
            let base = s
                .split('.')
                .next()
                .unwrap_or("")
                .trim_end_matches(' ')
                .to_ascii_uppercase();
            !s.is_empty()
                && !s.ends_with(['.', ' '])
                && !s
                    .chars()
                    .any(|c| c.is_control() || "\\:*?\"<>|".contains(c))
                && !matches!(
                    base.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                )
                && !matches!(
                    base.strip_prefix("COM")
                        .or_else(|| base.strip_prefix("LPT")),
                    Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
                )
        })
}

fn transfer(mut input: impl Read, mut output: impl Write, budget: &mut u64) -> Result<String> {
    let mut hash = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        *budget = budget
            .checked_sub(n as u64)
            .context("Snapshot exceeds 16 GiB")?;
        hash.update(&buf[..n]);
        output.write_all(&buf[..n])?;
    }
    Ok(hex::encode(hash.finalize()))
}

fn files(project: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let mut files = BTreeMap::new();
    for e in WalkDir::new(project).into_iter().filter_entry(|e| {
        let n = e.file_name().to_string_lossy();
        e.depth() == 0
            || !e.file_type().is_dir()
            || (!n.starts_with('.') && !matches!(n.as_ref(), "node_modules" | "build" | "target"))
    }) {
        let e = e?;
        if e.file_type().is_dir() {
            continue;
        }
        let name = e
            .path()
            .strip_prefix(project)?
            .to_str()
            .context("Project paths must be UTF-8")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        if name == "propolis-assets" || name.starts_with("propolis-assets/") {
            ensure!(
                e.file_type().is_file(),
                "Expected a regular research asset: {name}"
            );
        }
        if name == RESEARCH || !allowed(&name) {
            continue;
        }
        ensure!(
            e.file_type().is_file() && valid(&name),
            "Unsupported project entry {name}"
        );
        files.insert(name, e.into_path());
        ensure!(files.len() < MAX_FILES, "Too many project files");
    }
    Ok(files)
}

fn parent(file: &Path) -> &Path {
    file.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

// Hold one committed database image and check the same external inventory for
// both sinks. The callback streams straight to ZIP or the isolated replay tree.
fn capture(
    project: &Path,
    dir: &Path,
    emit: impl FnMut(&str, &Path, &mut u64) -> Result<String>,
) -> Result<(BTreeMap<String, String>, u64)> {
    capture_with(project, dir, |db| Store::snapshot(project, db), emit)
}

fn capture_with(
    project: &Path,
    dir: &Path,
    snapshot: impl FnOnce(&Path) -> Result<()>,
    mut emit: impl FnMut(&str, &Path, &mut u64) -> Result<String>,
) -> Result<(BTreeMap<String, String>, u64)> {
    fs::create_dir(dir.join(".propolis"))?;
    let db = dir.join(DB);
    let paths = files(project)?;
    snapshot(&db)?;
    let mut budget = LIMIT;
    let mut hashes = BTreeMap::new();
    if !paths.contains_key("lean-toolchain") {
        let pin = tempfile::NamedTempFile::new_in(dir)?;
        fs::write(pin.path(), lean::toolchain(project)?)?;
        hashes.insert(
            "lean-toolchain".into(),
            emit("lean-toolchain", pin.path(), &mut budget)?,
        );
    }
    ensure!(
        paths.len() + hashes.len() < MAX_FILES,
        "Too many project files"
    );
    for (name, path) in &paths {
        let hash = emit(name, path, &mut budget)?;
        hashes.insert(name.clone(), hash);
    }
    // Refuse a changing source tree. The SQLite snapshot itself is already pinned.
    ensure!(
        files(project)? == paths,
        "Project files changed during capture"
    );
    let mut remaining = LIMIT;
    for (name, path) in paths {
        ensure!(
            hashes[&name] == transfer(File::open(path)?, io::sink(), &mut remaining)?,
            "Project changed during capture of {name}"
        );
    }

    Ok((hashes, budget))
}

fn copy_file(src: &Path, dest: &Path, budget: &mut u64) -> Result<String> {
    fs::create_dir_all(parent(dest))?;
    let file = File::create_new(dest)?;
    let hash = transfer(File::open(src)?, &file, budget)?;
    file.sync_all()?;
    Ok(hash)
}

// A migration keeps the entire portable tree at the old schema. The manifest
// is the completion marker. No newer source is ever overlaid on this image.
pub(crate) fn before_migration(
    project: &Path,
    version: i64,
    db: &rusqlite::Connection,
) -> Result<TempDir> {
    let dir = tempfile::Builder::new()
        .prefix(&format!("before-schema-{version}-"))
        .tempdir_in(project.join(".propolis"))?;
    let (mut hashes, mut budget) = capture_with(
        project,
        dir.path(),
        |path| {
            db.backup(
                rusqlite::MAIN_DB,
                path,
                None::<fn(rusqlite::backup::Progress)>,
            )?;
            File::options().write(true).open(path)?.sync_all()?;
            Ok(())
        },
        |name, src, budget| copy_file(src, &dir.path().join(name), budget),
    )?;
    hashes.insert(
        DB.into(),
        transfer(File::open(dir.path().join(DB))?, io::sink(), &mut budget)?,
    );
    let manifest = File::create_new(dir.path().join(MANIFEST))?;
    serde_json::to_writer(&manifest, &hashes)?;
    manifest.sync_all()?;
    Ok(dir)
}

/// Create a snapshot without replacing an existing archive.
pub fn pack(project: &Path, out: &Path) -> Result<Value> {
    ensure!(
        out.extension().is_some_and(|s| s == "prop"),
        "Choose a .prop destination"
    );
    let tmp = tempfile::tempdir()?;
    let mut staged = tempfile::NamedTempFile::new_in(parent(out))?;
    let mut zip = ZipWriter::new(staged.as_file_mut());
    let opts = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .large_file(true);
    let (mut hashes, mut budget) = capture(project, tmp.path(), |name, path, budget| {
        zip.start_file(name, opts)?;
        transfer(File::open(path)?, &mut zip, budget)
    })?;
    zip.start_file(RESEARCH, opts)?;
    let mut hash = Sha256::new();
    Store::export_research(tmp.path(), |line| {
        budget = budget
            .checked_sub(line.len() as u64)
            .context("Snapshot exceeds 16 GiB")?;
        zip.write_all(line)?;
        hash.update(line);
        Ok(())
    })?;
    hashes.insert(RESEARCH.into(), hex::encode(hash.finalize()));
    let manifest = Manifest {
        format: "propolis".into(),
        version: WRITE_VERSION,
        propolis: env!("CARGO_PKG_VERSION").into(),
        files: hashes,
    };
    zip.start_file(MANIFEST, opts)?;
    zip.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
    zip.finish()?.sync_all()?;
    let check = tempfile::tempdir()?;
    let mut summary = serde_json::to_value(extract(staged.path(), check.path())?)?;
    staged
        .persist_noclobber(out)
        .context("Choose a new archive name")?;
    summary["archive"] = json!(out);
    Ok(summary)
}

// zip indexes the last header for each raw name. Check that its index covers
// every central record, including on ZIP64 archives, before writing any file.
fn check_directory(file: &File, archive: &ZipArchive<&File>) -> Result<()> {
    ensure!(archive.len() <= MAX_FILES + 1, "Too many archive entries");
    let mut reader = BufReader::new(file);
    reader.seek(SeekFrom::Start(archive.central_directory_start()))?;
    for _ in 0..archive.len() {
        let mut header = [0; 46];
        reader.read_exact(&mut header)?;
        ensure!(header.starts_with(b"PK\x01\x02"), "Invalid ZIP directory");
        // Variable fields following the fixed header: filename, extra, comment.
        let skip = header[28..34]
            .chunks_exact(2)
            .map(|b| i64::from(u16::from_le_bytes([b[0], b[1]])))
            .sum();
        reader.seek_relative(skip)?;
    }
    let mut end = [0; 4];
    reader.read_exact(&mut end)?;
    ensure!(
        matches!(&end, b"PK\x05\x06" | b"PK\x06\x06"),
        "Duplicate or unexpected ZIP directory entry"
    );
    Ok(())
}

fn extract(path: &Path, dir: &Path) -> Result<Summary> {
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(&file)?;
    check_directory(&file, &archive)?;
    let mut budget = LIMIT;
    let mut seen = HashSet::new();
    let mut hashes = BTreeMap::new();
    let mut manifest: Option<Manifest> = None;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let name = std::str::from_utf8(entry.name_raw())?.to_owned();
        ensure!(
            entry.is_file()
                && !entry.is_symlink()
                && entry.compression() == CompressionMethod::Stored
                && seen.insert(name.to_lowercase()),
            "Duplicate or unsupported archive entry {name}"
        );
        if name == MANIFEST {
            ensure!(entry.size() <= 16 << 20, "Manifest too large");
            manifest = Some(serde_json::from_reader(entry.take((16 << 20) + 1))?);
            continue;
        }
        ensure!(
            valid(&name) && entry.size() <= budget,
            "Unsafe or oversized entry {name}"
        );
        let dest = dir.join(&name);
        fs::create_dir_all(parent(&dest))?;
        let file = File::create_new(dest)?;
        hashes.insert(name, transfer(&mut entry, &file, &mut budget)?);
        file.sync_all()?;
    }
    let manifest = manifest.context("Missing .prop manifest")?;
    ensure!(manifest.format == "propolis", "Unknown archive format");
    ensure!(
        manifest.files == hashes && hashes.contains_key("lean-toolchain"),
        "Snapshot inventory or SHA-256 mismatch"
    );
    lean::toolchain(dir)?;
    ensure!(
        manifest.version == WRITE_VERSION,
        "Unsupported .prop version {}. Use a compatible release of Propolis.",
        manifest.version
    );
    ensure!(hashes.contains_key(RESEARCH), "Missing research stream");
    let stream = dir.join(RESEARCH);
    Store::import_research(dir, File::open(&stream)?)?;
    fs::remove_file(stream)?;
    Summary::check(
        dir,
        Some(ArchiveInfo {
            files: hashes.len(),
            version: manifest.version,
            created_by: manifest.propolis,
            inventory: hashes.into_keys().collect(),
            verification: "historical",
            notice: "Includes private history and job output. Checksums do not authenticate the author. Review code before running it.",
        }),
    )
}

/// Read only the schema marker. Recheck it once owners have stopped.
pub fn compatible(project: &Path, target: i64) -> Result<bool> {
    let path = project.join(DB);
    if !path.try_exists()? {
        return Ok(true);
    }
    let db =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")?;
    let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    ensure!(
        version >= crate::store::BASELINE,
        "Unsupported workspace schema {version}"
    );
    Ok(version <= target)
}

/// Prepare a side-by-side project before switching to an older executable.
pub fn rollback_copy(project: &Path, target: i64) -> Result<Option<tempfile::TempDir>> {
    if compatible(project, target)? {
        return Ok(None);
    }
    let project = project.canonicalize()?;
    let home = project.join(".propolis");
    let mut candidates = Vec::new();
    for entry in fs::read_dir(&home)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(v) = name
            .to_str()
            .and_then(|s| s.strip_prefix("before-schema-"))
            .and_then(|s| s.split_once('-'))
            .and_then(|(n, _)| n.parse::<i64>().ok())
        else {
            continue;
        };
        if (crate::store::BASELINE..=target).contains(&v) && entry.file_type()?.is_dir() {
            candidates.push((v, entry.metadata()?.modified()?, entry.path()));
        }
    }
    candidates.sort_unstable();
    let mut last_error = None;
    for (v, _, src) in candidates.into_iter().rev() {
        match recover_image(&src, &project, v) {
            Ok(copy) => return Ok(Some(copy)),
            Err(e) => {
                last_error = Some(e.context(format!("Invalid recovery image {}", src.display())))
            }
        }
    }
    let error = last_error.unwrap_or_else(|| anyhow::anyhow!("No saved snapshot"));
    Err(error).with_context(|| format!(
        "{} has no recovery image compatible with schema {target}. Keep this release or install the older executable separately.",
        project.display()
    ))
}

fn recover_image(src: &Path, project: &Path, v: i64) -> Result<TempDir> {
    let copy = tempfile::Builder::new()
        .prefix("propolis-recovered-")
        .tempdir_in(parent(project))?;
    fs::create_dir(copy.path().join(".propolis"))?;
    let dest = copy.path().join(DB);
    let mut budget = LIMIT;
    let manifest = File::open(src.join(MANIFEST))?;
    ensure!(
        manifest.metadata()?.len() <= 64 << 20,
        "Recovery inventory too large"
    );
    let expected: BTreeMap<String, String> = serde_json::from_reader(manifest)?;
    let mut paths = files(src)?;
    paths.insert(DB.into(), src.join(DB));
    ensure!(
        paths.keys().eq(expected.keys()),
        "Incomplete recovery image"
    );
    for (name, path) in paths {
        ensure!(
            path.symlink_metadata()?.is_file()
                && copy_file(&path, &copy.path().join(&name), &mut budget)? == expected[&name],
            "Recovery checksum mismatch for {name}"
        );
    }
    let db =
        rusqlite::Connection::open_with_flags(&dest, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.execute_batch("PRAGMA trusted_schema=OFF;")?;
    ensure!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == v,
        "Recovery image has the wrong schema"
    );
    ensure!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? == "ok"
            && !db.prepare("PRAGMA foreign_key_check")?.exists([])?,
        "Invalid recovery image"
    );
    drop(db);
    fs::write(copy.path().join(".propolis/.gitignore"), "*\n")?;
    Ok(copy)
}

/// Validate the entire snapshot in a disposable directory.
pub fn inspect(path: &Path) -> Result<Value> {
    Ok(serde_json::to_value(extract(
        path,
        tempfile::tempdir()?.path(),
    )?)?)
}

/// Restore only into a new directory. Interrupted jobs are never resumed.
pub fn restore(path: &Path, dest: &Path) -> Result<Value> {
    ensure!(!dest.try_exists()?, "Choose a new project directory");
    let tmp = tempfile::tempdir_in(parent(dest))?;
    let mut report = serde_json::to_value(extract(path, tmp.path())?)?;
    drop(Store::open(tmp.path(), false)?);
    fs::write(tmp.path().join(".propolis/.gitignore"), "*\n")?;
    ensure!(!dest.try_exists()?, "Destination already exists");
    fs::rename(tmp.path(), dest)?;
    report["project"] = json!(dest);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_manifest_keys_are_not_overwritten() {
        let input =
            r#"{"format":"propolis","version":2,"propolis":"0.5.0","files":{"a":"old","a":"new"}}"#;
        assert!(serde_json::from_str::<Manifest>(input).is_err());
    }

    #[test]
    fn portable_names_distinguish_device_numbers_from_letters() {
        for name in ["Comp.lean", "propolis-assets/comb.csv", "LptX.lean"] {
            assert!(valid(name), "{name}");
        }
        for name in [
            "COM1.lean",
            "propolis-assets/lpt9.csv",
            "Com².lean",
            "AUX .lean",
        ] {
            assert!(!valid(name), "{name}");
        }
    }

    #[test]
    fn live_capture_rejects_a_source_changed_during_copy() -> Result<()> {
        let src = TempDir::new()?;
        let dst = TempDir::new()?;
        drop(Workspace::open(src.path(), false)?);
        let file = src.path().join("Input.lean");
        fs::write(&file, "def n := 1")?;
        let result = capture(src.path(), dst.path(), |name, path, budget| {
            let digest = transfer(File::open(path)?, io::sink(), budget)?;
            if name == "Input.lean" {
                fs::write(path, "def n := 2")?;
            }
            Ok(digest)
        });
        assert!(result.unwrap_err().to_string().contains("Input.lean"));
        Ok(())
    }
}
