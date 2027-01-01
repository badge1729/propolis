//! Portable project snapshots. No worker starts on inspect or restore.
use crate::{
    Workspace, lean, publish_directory,
    store::{DB, Store},
};
use anyhow::{Context, Result, ensure};
use caseless::Caseless;
use rawzip::{CompressionMethod, FileReader, ZipArchive, ZipArchiveWriter, ZipEntry};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::TempDir;
use unicode_normalization::UnicodeNormalization;
use walkdir::WalkDir;
mod doctor;
pub use doctor::diagnose;
mod verify;
pub use verify::verify;

const LIMIT: u64 = 16 << 30;
const MAX_FILES: usize = 50000;
const MAX_MANIFEST: u64 = 16 << 20;
const RESEARCH: &str = "research.jsonl";
const WRITE_VERSION: u32 = 2;
const MANIFEST: &str = "manifest.json";
const PROJECT_FILES: [&str; 4] = [
    "lean-toolchain",
    "lakefile.lean",
    "lakefile.toml",
    "lake-manifest.json",
];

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

fn visible(part: &str) -> bool {
    !part.starts_with('.') && !matches!(part, "node_modules" | "target" | "build")
}

fn allowed(path: &str) -> bool {
    if let Some(asset) = path.strip_prefix("propolis-assets/") {
        return asset.split('/').all(visible);
    }
    if path == RESEARCH || PROJECT_FILES.contains(&path) {
        return true;
    }
    if let Some(rest) = path.strip_prefix("dist/propolis/") {
        return rest.split_once('/').is_some_and(|(dir, name)| {
            !dir.starts_with('.') && crate::publication::filenames().any(|file| file == name)
        });
    }
    path.ends_with(".lean") && path.split('/').all(|s| s != "dist" && visible(s))
}
fn valid(path: &str) -> bool {
    path.len() <= 1024
        && allowed(path)
        && path.split('/').all(|s| {
            !s.is_empty()
                && !s.ends_with(['.', ' '])
                && !s
                    .chars()
                    .any(|c| c.is_control() || "\\:*?\"<>|".contains(c))
                && !crate::local::windows_device(s)
        })
}

// NUL sorts before any valid filename character, keeping each directory
// next to all its descendants. Only adjacent names can introduce a new
// spelling for an existing component or a file/directory conflict.
fn check_names<'a>(paths: impl IntoIterator<Item = &'a str>) -> Result<()> {
    let mut paths: Vec<_> = paths.into_iter().collect();
    paths.sort_by_cached_key(|p| {
        p.nfd()
            .default_case_fold()
            .nfd()
            .map(|c| if c == '/' { '\0' } else { c })
            .collect::<String>()
    });
    for pair in paths.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let distinct = a
            .split('/')
            .zip(b.split('/'))
            .find(|(x, y)| x != y)
            .is_some_and(|(x, y)| !caseless::canonical_caseless_match_str(x, y));
        ensure!(
            distinct,
            "Duplicate or conflicting archive paths: {a} and {b}"
        );
    }
    Ok(())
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

fn reserved_paths() -> Vec<&'static Path> {
    PROJECT_FILES
        .into_iter()
        .chain(["propolis-assets", "dist/propolis"])
        .map(Path::new)
        .collect()
}

// On case-insensitive volumes a canonical lookup may succeed even when
// the spelling stored on disk or in a ZIP would omit that input on repack.
fn check_spelling(project: &Path, unseen: Vec<&Path>) -> Result<()> {
    for name in unseen {
        let path = project.join(name);
        ensure!(
            !path.try_exists()?,
            "Use the exact spelling for project path {}",
            path.display()
        );
    }
    Ok(())
}

fn files(project: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let mut files = BTreeMap::new();
    let dist = project.join("dist");
    let publications = dist.join("propolis");
    let assets = project.join("propolis-assets");
    let mut unseen = reserved_paths();
    for e in WalkDir::new(project).into_iter().filter_entry(|e| {
        // Follow the prefixes of the actual package files, including nested
        // paper and verification paths. A package can be called build or target.
        if let Ok(relative) = e.path().strip_prefix(&publications) {
            let mut parts = relative.components();
            let Some(package) = parts.next() else {
                return true;
            };
            return !package.as_os_str().to_string_lossy().starts_with('.')
                && crate::publication::filenames()
                    .any(|file| Path::new(file).starts_with(parts.as_path()));
        }
        if e.path().starts_with(&dist) {
            return e.depth() == 1;
        }
        let n = e.file_name().to_string_lossy();
        e.depth() == 0 || visible(&n) && (n != "dist" || e.path().starts_with(&assets))
    }) {
        let e = e?;
        let relative = e.path().strip_prefix(project)?;
        if e.depth() <= 2 {
            unseen.retain(|path| *path != relative);
        }
        if e.file_type().is_dir() {
            continue;
        }
        let name = relative
            .to_str()
            .context("Project paths must be UTF-8")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        // WalkDir does not descend through links. A linked source directory
        // can hide Lean modules even though its own name doesn't end in .lean.
        if matches!(name.as_str(), "propolis-assets" | "dist/propolis") {
            anyhow::bail!("Expected a directory at {name}");
        }
        if name == "dist"
            || name.starts_with("propolis-assets/")
            || name.starts_with("dist/propolis/")
            || e.path_is_symlink() && e.path().is_dir()
        {
            ensure!(e.file_type().is_file(), "Unsupported project entry {name}");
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
    check_spelling(project, unseen)?;
    // Generated names also reserve their paths for migration and replay.
    let missing_pin = (!files.contains_key("lean-toolchain")).then_some("lean-toolchain");
    check_names(
        files
            .keys()
            .map(String::as_str)
            .chain([MANIFEST, RESEARCH])
            .chain(missing_pin),
    )?;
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
    snapshot: impl FnOnce(&Path) -> Result<()>,
) -> Result<TempDir> {
    let dir = tempfile::Builder::new()
        .prefix(&format!("before-schema-{version}-"))
        .tempdir_in(project.join(".propolis"))?;
    let (mut hashes, mut budget) =
        capture_with(project, dir.path(), snapshot, |name, src, budget| {
            copy_file(src, &dir.path().join(name), budget)
        })?;
    let db = File::options()
        .read(true)
        .write(true)
        .open(dir.path().join(DB))?;
    db.sync_all()?;
    hashes.insert(DB.into(), transfer(db, io::sink(), &mut budget)?);
    let manifest = File::create_new(dir.path().join(MANIFEST))?;
    serde_json::to_writer(&manifest, &hashes)?;
    manifest.sync_all()?;
    Ok(dir)
}

/// Create a snapshot without replacing an existing archive.
pub fn pack(project: &Path, out: &Path) -> Result<Value> {
    let archive = serde_json::to_value(out).context("Archive path must be valid UTF-8")?;
    ensure!(
        out.extension().is_some_and(|s| s == "prop"),
        "Choose a .prop destination"
    );
    let out = crate::local::native_target(out)?;
    let staged = tempfile::NamedTempFile::new_in(parent(&out))?;
    write_archive(project, staged.as_file())?;
    let mut summary = inspect(staged.path())?;
    staged
        .persist_noclobber(out)
        .context("Choose a new archive name")?;
    summary["archive"] = archive;
    Ok(summary)
}

fn add_file<T>(
    archive: &mut ZipArchiveWriter<impl Write>,
    name: &str,
    write: impl FnOnce(&mut dyn Write) -> Result<T>,
) -> Result<T> {
    let (mut entry, options) = archive.new_file(name).start()?;
    let mut stream = options.wrap(&mut entry);
    let result = write(&mut stream)?;
    let (_, descriptor) = stream.finish()?;
    entry.finish(descriptor)?;
    Ok(result)
}

fn write_archive(project: &Path, file: &File) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut zip = ZipArchiveWriter::new(BufWriter::new(file));
    let (mut hashes, mut budget) = capture(project, tmp.path(), |name, path, budget| {
        add_file(&mut zip, name, |out| {
            transfer(File::open(path)?, out, budget)
        })
    })?;
    let mut hash = Sha256::new();
    add_file(&mut zip, RESEARCH, |out| {
        Store::export_research(tmp.path(), |line| {
            budget = budget
                .checked_sub(line.len() as u64)
                .context("Snapshot exceeds 16 GiB")?;
            out.write_all(line)?;
            hash.update(line);
            Ok(())
        })
    })?;
    hashes.insert(RESEARCH.into(), hex::encode(hash.finalize()));
    let manifest = Manifest {
        format: "propolis".into(),
        version: WRITE_VERSION,
        propolis: env!("CARGO_PKG_VERSION").into(),
        files: hashes,
    };
    add_file(&mut zip, MANIFEST, |out| {
        Ok(serde_json::to_writer_pretty(out, &manifest)?)
    })?;
    zip.finish()?.flush()?;
    file.sync_all()?;
    Ok(())
}

struct Member<'a> {
    name: String,
    offset: u64,
    entry: ZipEntry<'a, FileReader>,
}

// Stream the directory into a bounded list. An untrusted entry count never
// determines an allocation, and duplicate names cannot disappear in an index.
fn members<'a>(
    archive: &'a ZipArchive<FileReader>,
    buffer: &mut [u8],
) -> Result<(Manifest, Vec<Member<'a>>)> {
    let mut directory = archive.entries(buffer);
    let mut files = Vec::new();
    let mut remaining = LIMIT;
    let mut local = vec![0; rawzip::RECOMMENDED_BUFFER_SIZE];
    let mut name_bytes = 0;
    let mut manifest = None;
    while let Some(header) = directory.next_entry()? {
        ensure!(files.len() <= MAX_FILES, "Too many archive entries");
        let name = std::str::from_utf8(header.file_path().as_bytes())?;
        name_bytes += name.len() as u64;
        ensure!(
            name_bytes <= MAX_MANIFEST + MANIFEST.len() as u64,
            "Manifest too large"
        );
        ensure!(
            name == MANIFEST || valid(name),
            "Unsafe archive path {name}"
        );
        let size = header.uncompressed_size_hint();
        if name == MANIFEST {
            ensure!(manifest.is_none(), "Duplicate archive manifest");
            ensure!(size <= MAX_MANIFEST, "Manifest too large");
        } else {
            remaining = remaining
                .checked_sub(size)
                .context("Snapshot exceeds 16 GiB")?;
        }
        let entry = archive.get_entry(header.wayfinder())?;
        let file = entry.local_header(&mut local)?;
        // Streamed ZIPs put the CRC and sizes after the payload. Older
        // Propolis archives store them in the local header.
        let declared = match entry.reader().data_descriptor()? {
            Some(d) => (d.crc32(), d.compressed_size(), d.uncompressed_size()),
            None => (
                file.crc32(),
                file.compressed_size_hint(),
                file.uncompressed_size_hint(),
            ),
        };
        ensure!(
            !header.is_dir()
                && matches!(header.mode().value() & 0o170000, 0 | 0o100000)
                && !header.flags().is_encrypted()
                && header.flags() == file.flags()
                && header.compressed_size_hint() == size
                && declared == (header.crc32(), size, size)
                && header.compression_method() == CompressionMethod::STORE
                && file.compression_method() == CompressionMethod::STORE
                && file.file_path().as_bytes() == name.as_bytes(),
            "Unsupported or inconsistent archive entry {name}"
        );
        if name == MANIFEST {
            let input = entry.verifying_reader(entry.reader());
            manifest = Some(serde_json::from_reader::<_, Manifest>(BufReader::new(
                input,
            ))?);
        }
        files.push(Member {
            name: name.to_owned(),
            offset: header.local_header_offset(),
            entry,
        });
    }
    ensure!(
        files.len() as u64 == archive.entries_hint(),
        "Invalid ZIP entry count"
    );
    check_names(files.iter().map(|file| file.name.as_str()))?;
    let manifest = manifest.context("Missing archive manifest")?;
    ensure!(manifest.format == "propolis", "Unknown archive format");
    ensure!(
        manifest.version == WRITE_VERSION,
        "Unsupported .prop version {}. Use a compatible release of Propolis.",
        manifest.version
    );
    ensure!(
        manifest.files.contains_key(RESEARCH),
        "Missing research stream"
    );
    ensure!(
        manifest.files.contains_key("lean-toolchain"),
        "Missing Lean toolchain"
    );
    ensure!(
        files.len() == manifest.files.len() + 1,
        "Snapshot inventory mismatch"
    );

    // In physical order, each file must finish before the next header. Verify
    // the complete inventory before even a temporary payload is created.
    files.sort_unstable_by_key(|f| f.offset);
    let mut limit = archive.directory_offset();
    for file in files.iter().rev() {
        ensure!(
            file.entry.compressed_data_range().1 <= limit,
            "Overlapping ZIP entries"
        );
        limit = file.offset;
        ensure!(
            file.name == MANIFEST || manifest.files.contains_key(&file.name),
            "Undeclared archive entry {}",
            file.name
        );
    }
    Ok((manifest, files))
}

fn extract(path: &Path, dir: &Path, durable: bool) -> Result<Summary> {
    let mut buffer = vec![0; rawzip::RECOMMENDED_BUFFER_SIZE];
    let archive = ZipArchive::from_file(File::open(path)?, &mut buffer)?;
    let (manifest, files) = members(&archive, &mut buffer)?;
    let mut budget = LIMIT;
    let mut unseen = reserved_paths();
    for Member { name, entry, .. } in files {
        if name == MANIFEST {
            continue;
        }
        unseen.retain(|path| !Path::new(&name).starts_with(path));
        let dest = dir.join(&name);
        fs::create_dir_all(parent(&dest))?;
        let file = File::create_new(dest)?;
        let input = entry.verifying_reader(entry.reader());
        ensure!(
            transfer(input, &file, &mut budget)? == manifest.files[&name],
            "SHA-256 mismatch for {name}"
        );
        if durable && name != RESEARCH {
            file.sync_all()?;
        }
    }
    drop(archive);
    check_spelling(dir, unseen)?;
    lean::toolchain(dir)?;
    let stream = dir.join(RESEARCH);
    Store::import_research(dir, File::open(&stream)?)?;
    fs::remove_file(stream)?;
    Summary::check(
        dir,
        Some(ArchiveInfo {
            files: manifest.files.len(),
            version: manifest.version,
            created_by: manifest.propolis,
            inventory: manifest.files.into_keys().collect(),
            verification: "historical",
            notice: "Includes private history and job output. Checksums do not authenticate the author. Review code before running it.",
        }),
    )
}

/// Check the workspace layout without migrating it. Recheck after owners stop.
pub fn compatible(project: &Path, target: i64) -> Result<bool> {
    Ok(Store::schema_version(project)?.is_none_or(|version| version <= target))
}

/// Hash the portable research stream on one audited, read-only SQLite snapshot.
///
/// # Errors
/// Returns an error if the database is unreadable or its history is inconsistent.
pub fn history_digest(project: &Path) -> Result<String> {
    Store::history_digest(project)
}

/// Test a trusted candidate executable after services drain.
///
/// # Errors
/// Fails if the reader cannot reproduce the complete history within the time limit.
pub fn check_downgrade(project: &Path, candidate: &Path, version: &str) -> Result<()> {
    if !Store::database_exists(project)? {
        return Ok(());
    }
    let timeout = Duration::from_secs(600);
    let mut cmd = std::process::Command::new(candidate);
    cmd.arg("--project").arg(project);
    let digest = if version == "0.5.0" {
        // The baseline predates history-digest. Its pack command also
        // inspects the finished archive before reporting success.
        let tmp = tempfile::tempdir()?;
        let archive = tmp.path().join("candidate.prop");
        cmd.args(["pack", "--output"]).arg(&archive);
        crate::run_update(cmd, timeout)?;
        let mut buffer = vec![0; rawzip::RECOMMENDED_BUFFER_SIZE];
        let zip = ZipArchive::from_file(File::open(archive)?, &mut buffer)?;
        let (manifest, _) = members(&zip, &mut buffer)?;
        manifest.files[RESEARCH].clone()
    } else {
        cmd.arg("history-digest");
        crate::run_update(cmd, timeout)?.trim().to_owned()
    };
    ensure!(
        digest == history_digest(project)?,
        "Candidate would change the saved research history"
    );
    Ok(())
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
    ensure!(Store::database_exists(src)?, "Missing recovery database");
    let manifest = src.join(MANIFEST);
    let meta = crate::local::file(&manifest)?.context("Missing recovery inventory")?;
    ensure!(meta.len() <= 64 << 20, "Recovery inventory too large");
    let mut reader = serde_json::Deserializer::from_reader(BufReader::new(File::open(manifest)?));
    let expected = inventory(&mut reader)?;
    reader.end()?;
    let mut paths = files(src)?;
    paths.insert(DB.into(), src.join(DB));
    ensure!(
        paths.keys().eq(expected.keys()),
        "Incomplete recovery image"
    );
    let copy = tempfile::Builder::new()
        .prefix("propolis-recovered-")
        .tempdir_in(parent(project))?;
    fs::create_dir(copy.path().join(".propolis"))?;
    let mut budget = LIMIT;
    for (name, path) in paths {
        ensure!(
            path.symlink_metadata()?.is_file()
                && copy_file(&path, &copy.path().join(&name), &mut budget)? == expected[&name],
            "Recovery checksum mismatch for {name}"
        );
    }
    Store::check_recovery(copy.path(), v)?;
    fs::write(copy.path().join(".propolis/.gitignore"), "*\n")?;
    Ok(copy)
}

/// Validate the entire snapshot in a disposable directory.
pub fn inspect(path: &Path) -> Result<Value> {
    Ok(serde_json::to_value(extract(
        path,
        tempfile::tempdir()?.path(),
        false,
    )?)?)
}

/// Restore only into a new directory. Interrupted jobs are never resumed.
pub fn restore(path: &Path, dest: &Path) -> Result<Value> {
    let project = serde_json::to_value(dest).context("Destination must be valid UTF-8")?;
    ensure!(!dest.try_exists()?, "Choose a new project directory");
    let tmp = tempfile::tempdir_in(parent(dest))?;
    let mut report = serde_json::to_value(extract(path, tmp.path(), true)?)?;
    drop(Store::open(tmp.path(), false)?);
    publish_directory(tmp.path(), dest)?;
    report["project"] = project;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_schema_does_not_imply_same_history() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let archive = dir.path().join("earlier.prop");
        let ws = Workspace::open(dir.path(), false)?;
        ws.handle(json!({"op":"open","objective":"Exact values"}))?;
        pack(dir.path(), &archive)?;
        let digest = history_digest(dir.path())?;
        let mut buffer = vec![0; rawzip::RECOMMENDED_BUFFER_SIZE];
        let zip = ZipArchive::from_file(File::open(archive)?, &mut buffer)?;
        let (manifest, _) = members(&zip, &mut buffer)?;
        assert_eq!(digest, manifest.files[RESEARCH]);
        ws.handle(json!({"op":"write","content":"An extra revision"}))?;
        assert_ne!(digest, history_digest(dir.path())?);
        Ok(())
    }

    #[test]
    fn repeated_manifest_keys_are_not_overwritten() {
        let input =
            r#"{"format":"propolis","version":2,"propolis":"0.5.0","files":{"a":"old","a":"new"}}"#;
        assert!(serde_json::from_str::<Manifest>(input).is_err());
    }

    #[test]
    fn invalid_inventories_fail_before_any_payload_is_written() -> Result<()> {
        for (version, reason) in [
            (WRITE_VERSION + 1, "Unsupported .prop version"),
            (WRITE_VERSION, "Undeclared archive entry Extra.lean"),
        ] {
            let file = tempfile::NamedTempFile::new()?;
            let mut zip = ZipArchiveWriter::new(file.as_file());
            add_file(&mut zip, "lean-toolchain", |out| Ok(out.write_all(b"pin")?))?;
            add_file(&mut zip, "Extra.lean", |_| Ok(()))?;
            add_file(&mut zip, MANIFEST, |out| {
                Ok(serde_json::to_writer(
                    out,
                    &json!({
                        "format":"propolis", "version":version, "propolis":"test",
                        "files":{"lean-toolchain":"a","research.jsonl":"b"}
                    }),
                )?)
            })?;
            zip.finish()?;
            let dir = TempDir::new()?;
            let error = extract(file.path(), dir.path(), false)
                .err()
                .context("Accepted invalid archive")?;
            assert!(error.to_string().contains(reason), "{error:#}");
            assert!(fs::read_dir(dir.path())?.next().is_none());
        }
        Ok(())
    }

    #[test]
    fn portable_paths_reject_colliding_components_in_either_order() -> Result<()> {
        for [a, b] in [
            ["A.lean", "a.lean/B.lean"],
            ["Ω/First.lean", "Ω/Other.lean"],
            ["é.lean", "e\u{301}.lean"],
            ["Σ.lean", "ς.lean"],
            ["Straße.lean", "STRASSE.lean"],
        ] {
            for (first, second) in [(a, b), (b, a)] {
                assert!(check_names([first, "a.lean!.lean", second]).is_err());
            }
        }
        check_names(["Ω/First.lean", "Ω/Second.lean"])
    }

    #[test]
    fn restore_cannot_replace_a_directory_claimed_during_extraction() -> Result<()> {
        let root = TempDir::new()?;
        let staged = tempfile::tempdir_in(root.path())?;
        let dest = root.path().join("project");
        fs::create_dir(&dest)?;
        assert!(publish_directory(staged.path(), &dest).is_err());
        assert!(staged.path().is_dir() && dest.is_dir());
        Ok(())
    }

    #[test]
    fn capture_rejects_directory_aliases_of_generated_files() -> Result<()> {
        for name in ["MANIFEST.JSON", "Research.jsonl", "Lean-Toolchain"] {
            let src = TempDir::new()?;
            let folder = src.path().join(name);
            fs::create_dir(&folder)?;
            fs::write(folder.join("Proof.lean"), "def x := 1")?;
            assert!(files(src.path()).is_err(), "{name}");
        }
        Ok(())
    }

    #[test]
    fn reserved_spelling_depends_on_the_host_filesystem() -> Result<()> {
        for canonical in PROJECT_FILES
            .into_iter()
            .chain(["propolis-assets", "dist/propolis"])
        {
            let src = TempDir::new()?;
            let variant = src.path().join(canonical.to_ascii_uppercase());
            if PROJECT_FILES.contains(&canonical) {
                fs::write(variant, "")?;
            } else {
                fs::create_dir_all(variant)?;
            }
            let exact = src.path().join(canonical);
            assert_eq!(files(src.path()).is_err(), exact.exists(), "{canonical}");
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn recovery_rejects_a_linked_manifest_before_reading_it() -> Result<()> {
        let src = TempDir::new()?;
        fs::create_dir(src.path().join(".propolis"))?;
        let db = src.path().join(DB);
        fs::write(&db, "{}")?;
        std::os::unix::fs::symlink(db, src.path().join(MANIFEST))?;
        let error = recover_image(src.path(), src.path(), crate::store::BASELINE).unwrap_err();
        assert!(error.to_string().contains(MANIFEST), "{error:#}");
        Ok(())
    }

    #[test]
    fn capture_keeps_all_publication_files_without_package_caches() -> Result<()> {
        let src = TempDir::new()?;
        let mut expected = BTreeMap::new();
        for file in crate::publication::filenames() {
            let name = format!("dist/propolis/build/{file}");
            let path = src.path().join(&name);
            fs::create_dir_all(parent(&path))?;
            fs::write(&path, "")?;
            expected.insert(name, path);
        }
        let cache = src.path().join("dist/propolis/build/cache/Proof.lean");
        fs::create_dir_all(parent(&cache))?;
        fs::write(cache, "")?;
        assert_eq!(files(src.path())?, expected);
        Ok(())
    }

    #[test]
    fn capture_cannot_silently_omit_an_asset_or_publication_tree() -> Result<()> {
        for name in ["propolis-assets", "dist/propolis"] {
            let src = TempDir::new()?;
            let path = src.path().join(name);
            fs::create_dir_all(parent(&path))?;
            fs::write(path, "expected a folder")?;
            assert!(files(src.path()).is_err(), "{name}");
        }
        #[cfg(unix)]
        {
            let src = TempDir::new()?;
            let package = src.path().join("dist/propolis/linked");
            fs::create_dir_all(parent(&package))?;
            std::os::unix::fs::symlink(src.path(), package)?;
            assert!(files(src.path()).is_err());
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn capture_checks_source_links_only_inside_the_portable_tree() -> Result<()> {
        use std::os::unix::fs::symlink;
        let src = TempDir::new()?;
        let shared = TempDir::new()?;
        let module = shared.path().join("Lemma.lean");
        fs::write(&module, "def x := 1")?;
        symlink(&module, src.path().join("notes.txt"))?;
        for ignored in [
            "build",
            "dist/other",
            "dist/propolis/build/cache",
            "src/dist",
        ] {
            let dir = src.path().join(ignored);
            fs::create_dir_all(parent(&dir))?;
            symlink(shared.path(), dir)?;
        }
        assert!(files(src.path())?.is_empty());
        symlink(shared.path(), src.path().join("Proofs"))?;
        let error = files(src.path()).unwrap_err();
        assert!(error.to_string().contains("Proofs"), "{error:#}");
        Ok(())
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
