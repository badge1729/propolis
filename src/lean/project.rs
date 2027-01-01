//! A worker can be reused only for its own toolchain and project inputs.
use std::{
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use super::{
    WORKER,
    process::{Deadline, capture},
};

const PIN: &str = include_str!("../../lean-toolchain");

pub fn toolchain(project: &Path) -> Result<String> {
    let name = project.join("lean-toolchain");
    let pin = if name.try_exists()? {
        String::from_utf8(crate::read_bounded(&name, 64 << 10)?)?
    } else {
        PIN.into()
    };
    let pin = pin.trim().trim_start_matches('\u{feff}').trim();
    ensure!(
        !pin.is_empty() && !pin.starts_with('-') && !pin.contains(['\n', '\r', '\0']),
        "Invalid lean-toolchain"
    );
    Ok(pin.to_owned())
}

pub(crate) fn manifest(project: &Path) -> Result<Option<Vec<u8>>> {
    let path = project.join("lake-manifest.json");
    path.try_exists()?
        .then(|| crate::read_bounded(&path, 16 << 20))
        .transpose()
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Dependency {
    pub name: String,
    pub url: String,
    pub rev: String,
    #[serde(default)]
    pub inherited: bool,
    #[serde(rename = "type")]
    kind: String,
    sub_dir: Option<String>,
    config_file: Option<String>,
}

fn safe_component(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

impl Dependency {
    // Standalone packages regenerate Lake's configuration from portable pins.
    pub fn publication_config(&self) -> Result<&str> {
        let config = self.config_file.as_deref().unwrap_or("lakefile.lean");
        ensure!(
            self.url
                .strip_prefix("https://github.com/")
                .and_then(|repo| repo.split_once('/'))
                .is_some_and(|(owner, repo)| safe_component(owner) && safe_component(repo))
                && !self.rev.bytes().any(|b| b.is_ascii_uppercase())
                && self.sub_dir.is_none()
                && matches!(config, "lakefile.lean" | "lakefile.toml"),
            "Dependency {} needs a pinned GitHub release. Inline local definitions in the proof workspace.",
            self.name
        );
        Ok(config)
    }
}

pub(crate) fn dependencies(project: &Path, check_checkout: bool) -> Result<Vec<Dependency>> {
    #[derive(serde::Deserialize)]
    struct Manifest {
        packages: Vec<Dependency>,
    }

    let Some(bytes) = manifest(project)? else {
        ensure!(
            !project.join("lakefile.toml").is_file() && !project.join("lakefile.lean").is_file(),
            "Missing lake-manifest.json"
        );
        return Ok(vec![]);
    };
    let Manifest { packages } = serde_json::from_slice(&bytes)
        .context("Expected Git packages with name, URL and revision in lake-manifest.json")?;
    let mut names = std::collections::HashSet::new();
    for package in &packages {
        let name = &package.name;
        ensure!(
            safe_component(name) && names.insert(name),
            "Invalid or duplicate Lake dependency {name}"
        );
        ensure!(
            package.kind == "git"
                && !package.url.trim().is_empty()
                && package.rev.len() == 40
                && package.rev.bytes().all(|b| b.is_ascii_hexdigit()),
            "Missing portable Git pin for {name}"
        );
        ensure!(
            !check_checkout || project.join(".lake/packages").join(name).is_dir(),
            "Missing Lake checkout for {name}"
        );
    }
    Ok(packages)
}

fn empty_manifest(content: &[u8]) -> bool {
    let Ok(m) = serde_json::from_slice::<serde_json::Value>(content) else {
        return false;
    };
    m["packages"].as_array().is_some_and(Vec::is_empty)
        && m["lakeDir"] == ".lake"
        && m["packagesDir"] == ".lake/packages"
}

type Scan = Result<String, String>;

/// Concurrent observers queue behind a running scan. Take the pending batch
/// *before* reading files: no caller can join a scan that predates its query.
/// Never reuse a completed hash for another request, even for unchanged mtimes.
#[derive(Default)]
pub(crate) struct Observations {
    pending: std::sync::Mutex<std::sync::Arc<std::sync::OnceLock<Scan>>>,
    scanning: std::sync::Mutex<std::time::Duration>,
}

impl Observations {
    pub fn observe(&self, project: &Path, cancelled: &dyn Fn() -> bool) -> Result<String> {
        let result = self.batch(|shared| {
            fingerprint_for(project, &|| cancelled() && !shared()).map_err(|e| format!("{e:#}"))
        });
        ensure!(!cancelled(), "Lean project scan cancelled");
        result.map_err(anyhow::Error::msg)
    }

    fn batch(&self, scan: impl FnOnce(&dyn Fn() -> bool) -> Scan) -> Scan {
        let batch = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        batch
            .get_or_init(|| {
                use std::time::{Duration, Instant};
                let mut last = self.scanning.lock().unwrap_or_else(|e| e.into_inner());
                // On expensive trees let a burst join before starting I/O.
                // Remember only the cost, never the digest, across batches.
                if *last >= Duration::from_millis(100) {
                    std::thread::sleep(Duration::from_millis(3));
                }
                *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = Default::default();
                // The batch is closed. Stop on disconnect only if no other
                // reader is waiting for this same scan.
                let start = Instant::now();
                let result = scan(&|| std::sync::Arc::strong_count(&batch) > 1);
                *last = start.elapsed();
                result
            })
            .clone()
    }
}

// Hash project sources even for edits with identical length and timestamps.
// The manifest pins resolved dependencies. Edits inside third-party checkouts
// require a new dependency revision, just as with a normal Lake build.
pub fn fingerprint(project: &Path) -> Result<String> {
    fingerprint_for(project, &|| false)
}

pub(crate) fn fingerprint_for(project: &Path, cancelled: &dyn Fn() -> bool) -> Result<String> {
    fingerprint_with(project, || {
        ensure!(!cancelled(), "Lean project scan cancelled");
        Ok(())
    })
}

pub(super) fn fingerprint_with(
    project: &Path,
    checkpoint: impl Fn() -> Result<()>,
) -> Result<String> {
    checkpoint()?;
    let mut digest = Sha256::new();
    digest.update(WORKER);
    digest.update(toolchain(project)?);
    for key in [
        "ELAN_HOME",
        "LEAN",
        "LEAN_PATH",
        "LEAN_SRC_PATH",
        "LEAN_SYSROOT",
        "LEAN_GITHASH",
        "LAKE_HOME",
        "LAKE_CONFIG",
        "LAKE_PKG_URL_MAP",
        "LD_LIBRARY_PATH",
        "DYLD_LIBRARY_PATH",
        "PATH",
    ] {
        digest.update([0]);
        digest.update(key);
        if let Some(value) = env::var_os(key) {
            digest.update(b"=");
            digest.update(value.as_encoded_bytes());
        }
    }
    let sources = WalkDir::new(project)
        .follow_links(false)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| {
            let n = entry.file_name().to_string_lossy();
            entry.depth() == 0
                || (!n.starts_with('.')
                    && !matches!(n.as_ref(), "node_modules" | "target" | "dist" | "build"))
        });
    // Local Lake outputs and adjacent imports follow the same content
    // identity rule. Replacing a build artifact can preserve size and time.
    let build = project.join(".lake/build/lib/lean");
    let compiled = build
        .try_exists()?
        .then(|| WalkDir::new(&build).sort_by_file_name());
    let mut buffer = vec![0; 64 * 1024];
    for entry in sources.chain(compiled.into_iter().flatten()) {
        checkpoint()?;
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let rel = path.strip_prefix(project)?;
        let manifest = rel == Path::new("lake-manifest.json");
        let tracked = match path.extension().and_then(|e| e.to_str()) {
            Some("lean" | "olean") => true,
            Some("private" | "server") => path
                .file_stem()
                .is_some_and(|s| Path::new(s).extension().is_some_and(|e| e == "olean")),
            Some("ir" | "dll" | "so" | "dylib" | "trace") => path.starts_with(&build),
            _ => manifest || rel == Path::new("lakefile.toml"),
        };
        if !tracked {
            continue;
        }
        let mut file =
            fs::File::open(path).with_context(|| format!("Opening {}", path.display()))?;
        let mut hash = Sha256::new();
        // A first lake env may create the default empty manifest.
        if manifest {
            let mut prefix = Vec::new();
            file.by_ref()
                .take(buffer.len() as u64 + 1)
                .read_to_end(&mut prefix)?;
            if prefix.len() <= buffer.len() && empty_manifest(&prefix) {
                continue;
            }
            hash.update(prefix);
        }
        loop {
            let n = file
                .read(&mut buffer)
                .with_context(|| format!("Reading {}", path.display()))?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
            checkpoint()?;
        }
        digest.update([0]);
        digest.update(rel.as_os_str().as_encoded_bytes());
        digest.update([0]);
        digest.update(hash.finalize());
    }
    checkpoint()?;
    Ok(hex::encode(digest.finalize()))
}

pub(crate) struct Compiler {
    pub toolchain: String,
    binary: PathBuf,
    pub compiler_sha256: String,
    pub(super) cwd: PathBuf,
    use_lake: bool,
    lean_path: std::ffi::OsString,
}

// Keep the exact spelling for compiler checks and the numbers for release
// policies. Custom toolchains and moving aliases do not encode a release.
pub(crate) fn official_release(pin: &str) -> Option<(&str, [u32; 3], Option<u32>)> {
    let version = pin.strip_prefix("leanprover/lean4:v")?;
    let (major, rest) = version.split_once('.')?;
    let (minor, rest) = rest.split_once('.')?;
    let (patch, rc) = match rest.split_once("-rc") {
        Some((patch, rc)) => (patch, Some(rc.parse().ok()?)),
        None => (rest, None),
    };
    let parts = [
        major.parse().ok()?,
        minor.parse().ok()?,
        patch.parse().ok()?,
    ];
    Some((version, parts, rc))
}

pub(crate) fn check_version(toolchain: &str, actual: &str) -> Result<()> {
    // A standalone Lean executable earlier on PATH can silently ignore
    // ELAN_TOOLCHAIN. Only official release pins encode a literal version.
    if let Some((version, ..)) = official_release(toolchain) {
        ensure!(
            version == actual,
            "Lean {actual} does not match project pin {toolchain}. Check Elan and PATH."
        );
    }
    Ok(())
}

#[test]
fn compiler_must_match_the_exact_release_candidate() -> Result<()> {
    let pin = "leanprover/lean4:v4.35.0-rc2";
    check_version(pin, "4.35.0-rc2")?;
    for actual in ["4.35.0-rc1", "4.35.0", "4.36.0"] {
        assert!(check_version(pin, actual).is_err(), "{actual}");
    }
    assert!(check_version("leanprover/lean4:v4.35.0", "4.35.0-rc2").is_err());
    check_version("local-development", "4.35.0-rc2")
}

impl Compiler {
    pub fn unchanged(&self) -> bool {
        crate::file_digest(&self.binary).is_ok_and(|hash| hash == self.compiler_sha256)
    }

    pub fn resolve(project: &Path, deadline: &Deadline) -> Result<Self> {
        let pin = toolchain(project)?;
        let mut probe = super::setup::command(&pin, false)?;
        probe
            .arg("--print-prefix")
            .current_dir(project)
            .env("ELAN_TOOLCHAIN", &pin);
        let output = capture(probe, deadline).context(
            "Resolving Lean. For a missing toolchain, run `propolis setup lean` in the project",
        )?;
        let prefix = PathBuf::from(output.trim());
        ensure!(
            prefix.is_absolute() && output.trim().lines().count() == 1,
            "Lean returned an invalid compiler prefix"
        );
        let bin = prefix.join("bin");
        let binary = bin.join(format!("lean{}", env::consts::EXE_SUFFIX));
        ensure!(
            binary.is_file(),
            "Lean compiler missing at {}",
            binary.display()
        );
        let use_lake = project.join("lakefile.toml").try_exists()?
            || project.join("lakefile.lean").try_exists()?;
        // Avoid a project directory named "lean" shadowing Lean on Windows.
        let mut paths = vec![prefix.join("lib").join("lean")];
        if let Some(p) = env::var_os("LEAN_PATH") {
            paths.extend(env::split_paths(&p));
        }
        paths.push(std::path::absolute(project)?);
        Ok(Self {
            toolchain: pin,
            compiler_sha256: crate::file_digest(&binary)?,
            binary,
            cwd: project.to_owned(),
            use_lake,
            lean_path: env::join_paths(paths)?,
        })
    }

    // Both the verifier and the exported package must use Lake's co-located
    // compiler, even inside a shell that overrides Lean for a different project.
    fn lake_command(&self) -> Command {
        let mut cmd = Command::new(
            self.binary
                .with_file_name(format!("lake{}", env::consts::EXE_SUFFIX)),
        );
        cmd.env_remove("LAKE_OVERRIDE_LEAN").env_remove("LEAN");
        cmd
    }

    pub(crate) fn build_command(&self, dir: &Path) -> Command {
        let mut cmd = self.lake_command();
        cmd.current_dir(dir).env("ELAN_TOOLCHAIN", &self.toolchain);
        for key in [
            "LEAN_PATH",
            "LEAN_SRC_PATH",
            "LEAN_SYSROOT",
            "LAKE_CONFIG",
            "LAKE_PKG_URL_MAP",
        ] {
            cmd.env_remove(key);
        }
        cmd
    }
    pub fn invoke(&self) -> Command {
        // Let Lake install its complete environment for both verification
        // and replay. Never parse, truncate or log a dump of that environment.
        let mut lean = if self.use_lake {
            let mut cmd = self.lake_command();
            cmd.arg("env").arg(&self.binary);
            cmd
        } else {
            Command::new(&self.binary)
        };
        lean.current_dir(&self.cwd)
            .env("ELAN_TOOLCHAIN", &self.toolchain)
            .env("LEAN_PATH", &self.lean_path)
            .arg("-j2");
        lean
    }
}

#[test]
fn concurrent_observations_wait_for_a_fresh_scan() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let observations = Observations::default();
    let scans = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let gate = observations.scanning.lock().unwrap();
        let pending = observations.pending.lock().unwrap().clone();
        let threads: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    observations.batch(|shared| {
                        assert!(shared());
                        scans.fetch_add(1, Ordering::SeqCst);
                        Ok("fresh".into())
                    })
                })
            })
            .collect();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while Arc::strong_count(&pending) < 6 {
            assert!(std::time::Instant::now() < until);
            std::thread::yield_now();
        }
        drop(gate);
        for t in threads {
            assert_eq!(t.join().unwrap().unwrap(), "fresh");
        }
    });
    assert_eq!(scans.load(Ordering::SeqCst), 1);
    assert_eq!(observations.batch(|_| Ok("new".into())).unwrap(), "new");
}
