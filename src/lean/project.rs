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
        fs::read_to_string(name)?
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

pub(crate) fn dependencies(project: &Path, check_checkout: bool) -> Result<()> {
    let path = project.join("lake-manifest.json");
    if !path.exists() {
        ensure!(
            !project.join("lakefile.toml").is_file() && !project.join("lakefile.lean").is_file(),
            "Missing lake-manifest.json"
        );
        return Ok(());
    }
    let manifest: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
    for package in manifest["packages"]
        .as_array()
        .context("Missing Lake packages")?
    {
        let name = package["name"].as_str().context("Missing package name")?;
        ensure!(
            name.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                && !matches!(name, "" | "." | ".."),
            "Invalid dependency name"
        );
        ensure!(
            package["type"] == "git"
                && package["rev"]
                    .as_str()
                    .is_some_and(|r| r.len() == 40 && r.bytes().all(|b| b.is_ascii_hexdigit())),
            "Missing portable Git pin for {name}"
        );
        ensure!(
            !check_checkout || project.join(".lake/packages").join(name).is_dir(),
            "Missing Lake checkout for {name}"
        );
    }
    Ok(())
}

fn empty_manifest(content: &[u8]) -> bool {
    let Ok(m) = serde_json::from_slice::<serde_json::Value>(content) else {
        return false;
    };
    m["packages"].as_array().is_some_and(Vec::is_empty)
        && m["lakeDir"] == ".lake"
        && m["packagesDir"] == ".lake/packages"
}

/// Concurrent observers queue behind a running scan. Take the pending batch
/// *before* reading files: no caller can join a scan that predates its query.
/// Never reuse a completed hash for another request, even for unchanged mtimes.
#[derive(Default)]
pub(crate) struct Observations {
    pending: std::sync::Mutex<std::sync::Arc<std::sync::OnceLock<String>>>,
    scanning: std::sync::Mutex<()>,
}

impl Observations {
    pub fn observe(&self, project: &Path) -> String {
        self.batch(|| fingerprint(project).unwrap_or_default())
    }
    fn batch(&self, scan: impl FnOnce() -> String) -> String {
        let batch = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        batch
            .get_or_init(|| {
                let _gate = self.scanning.lock().unwrap_or_else(|e| e.into_inner());
                *self.pending.lock().unwrap_or_else(|e| e.into_inner()) = Default::default();
                scan()
            })
            .clone()
    }
}

// Hash project sources even for edits with identical length and timestamps.
// The manifest pins resolved dependencies. Edits inside third-party checkouts
// require a new dependency revision, just as with a normal Lake build.
pub fn fingerprint(project: &Path) -> Result<String> {
    fingerprint_with(project, || Ok(()))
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
    lake: Option<PathBuf>,
    lean_path: std::ffi::OsString,
}

pub(super) fn check_version(toolchain: &str, actual: &str) -> Result<()> {
    // A standalone Lean executable earlier on PATH can silently ignore
    // ELAN_TOOLCHAIN. Only official release pins encode a literal version.
    if let Some(version) = toolchain.strip_prefix("leanprover/lean4:v")
        && version.split('.').count() == 3
        && version.split('.').all(|n| n.parse::<u32>().is_ok())
    {
        ensure!(
            version == actual,
            "Lean {actual} does not match project pin {toolchain}. Check Elan and PATH."
        );
    }
    Ok(())
}

impl Compiler {
    pub fn unchanged(&self) -> bool {
        fs::read(&self.binary).is_ok_and(|bytes| crate::digest(bytes) == self.compiler_sha256)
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
        let lake = (project.join("lakefile.toml").try_exists()?
            || project.join("lakefile.lean").try_exists()?)
        .then(|| bin.join(format!("lake{}", env::consts::EXE_SUFFIX)));
        // Avoid a project directory named "lean" shadowing Lean on Windows.
        let mut paths = vec![prefix.join("lib").join("lean")];
        if let Some(p) = env::var_os("LEAN_PATH") {
            paths.extend(env::split_paths(&p));
        }
        paths.push(std::path::absolute(project)?);
        Ok(Self {
            toolchain: pin,
            compiler_sha256: crate::digest(fs::read(&binary)?),
            binary,
            cwd: project.to_owned(),
            lake,
            lean_path: env::join_paths(paths)?,
        })
    }

    pub(crate) fn build_command(&self, dir: &Path) -> Command {
        let mut cmd = Command::new(
            self.binary
                .with_file_name(format!("lake{}", env::consts::EXE_SUFFIX)),
        );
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
        let mut lean = if let Some(lake) = &self.lake {
            let mut cmd = Command::new(lake);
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
                    observations.batch(|| {
                        scans.fetch_add(1, Ordering::SeqCst);
                        "fresh".into()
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
            assert_eq!(t.join().unwrap(), "fresh");
        }
    });
    assert_eq!(scans.load(Ordering::SeqCst), 1);
    assert_eq!(observations.batch(|| "new".into()), "new");
}
