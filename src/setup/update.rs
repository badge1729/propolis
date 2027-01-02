//! Stage and verify away from the live installation. The same short
//! activation step serves an online update and an offline rollback.
use super::managed;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Seek, Write},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const PROBE: Duration = Duration::from_secs(30);
const VERSION: &str = env!("CARGO_PKG_VERSION");
// Two hexadecimal SHA-256 digests separated by one space.
const RECEIPT_BYTES: u64 = 64 + 1 + 64;

pub(super) fn release(version: &str) -> Result<[u32; 3]> {
    let invalid = || anyhow::anyhow!("Expected a release version such as v0.5.0");
    let mut parts = version.split('.');
    let mut number = || {
        parts
            .next()
            .filter(|part| part.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|part| part.parse().ok())
            .ok_or_else(invalid)
    };
    let result = [number()?, number()?, number()?];
    ensure!(parts.next().is_none(), "{}", invalid());
    Ok(result)
}

fn check_destination(version: &str) -> Result<()> {
    ensure!(
        release(version)? >= [0, 5, 0],
        "Propolis {version} predates the v0.5.0 workspace baseline. Use the installer with a separate empty directory and a pre-upgrade project copy."
    );
    Ok(())
}

// Pass user input as data. Reuse the same checksum-verifying scripts as
// the first install. Resolve latest once and pin the subsequent download.
fn installer(dir: &Path, version: &str, resolve: bool) -> Result<String> {
    #[cfg(windows)]
    let (program, args) = (
        "powershell.exe",
        [
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("../../scripts/install.ps1"),
        ],
    );
    #[cfg(not(windows))]
    let (program, args) = ("sh", ["-c", include_str!("../../scripts/install.sh")]);
    let mut command = Command::new(program);
    command
        .args(args)
        .env("PROPOLIS_INSTALL_DIR", dir)
        .env("PROPOLIS_VERSION", version)
        .env("PROPOLIS_RESOLVE_ONLY", if resolve { "1" } else { "0" });
    let stdout =
        propolis::run_update(command, Duration::from_secs(600)).context("Update failed")?;
    Ok(stdout.trim().to_owned())
}

pub(super) fn version(path: &Path) -> Result<String> {
    let mut command = Command::new(path);
    command.arg("--version");
    let stdout = propolis::run_update(command, PROBE).context("Cannot read executable version")?;
    let version = stdout
        .trim()
        .strip_prefix("propolis ")
        .context("Unexpected executable")?;
    release(version)?;
    Ok(version.into())
}

// The updater is still the outgoing binary. Ask the verified candidate for
// its own guide in an isolated profile, including on rollback to 0.5.0.
fn candidate_guide(staged: &Path, profile: &Path) -> Result<String> {
    let mut command = Command::new(staged);
    command
        .args(["setup", "codex"])
        .env("HOME", profile)
        .env("USERPROFILE", profile);
    propolis::run_update(command, PROBE).context("Cannot read the candidate's agent guide")?;
    super::guide(&profile.join(".agents/skills/propolis/SKILL.md"))
        .context("Cannot read the staged guide")
}

fn digest(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok(hex::encode(hash.finalize()))
}

// One receipt doubles as the per-installation lock, even for clients in
// different registries. Bind a backup to the executable it can replace.
fn receipt(path: &Path) -> Result<fs::File> {
    let file = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    fs2::FileExt::try_lock_exclusive(&file).context("Another update is in progress")?;
    Ok(file)
}

fn restore(backup: &Path, staged: &Path, receipt: &mut fs::File, active: &str) -> Result<()> {
    receipt.rewind()?;
    let expected = super::read_text(receipt, RECEIPT_BYTES)?;
    ensure!(
        !expected.is_empty() && backup.is_file(),
        "No previous Propolis executable to restore"
    );
    fs::copy(backup, staged)?;
    ensure!(
        expected == format!("{} {active}", digest(staged)?),
        "Rollback checksum mismatch. The installation or its backup has changed."
    );
    Ok(())
}

// Keep the existing rollback pair intact until the executable changes. The
// pending receipt is published first. Its two digests tell us which side of
// the switch we reached if the process exited before cleanup.
struct Activation {
    receipt: fs::File,
    backup: PathBuf,
    pending: PathBuf,
    incoming: PathBuf,
    policy: PathBuf,
}

impl Activation {
    fn lock(dir: &Path) -> Result<Self> {
        let state = dir.join(".propolis.rollback");
        let backup = dir.join(".propolis.previous");
        let pending = dir.join(".propolis.rollback.tmp");
        let incoming = dir.join(".propolis.previous.tmp");
        let policy = dir.join(".propolis-channel.tmp");
        for file in [&backup, &state, &pending, &incoming, &policy] {
            if let Ok(meta) = file.symlink_metadata() {
                ensure!(
                    meta.is_file(),
                    "Expected a regular file at {}",
                    file.display()
                );
            }
        }
        Ok(Self {
            receipt: receipt(&state)?,
            backup,
            pending,
            incoming,
            policy,
        })
    }

    fn prepare(&self, before: &str, after: &str, channel: &str) -> Result<()> {
        let dir = self
            .pending
            .parent()
            .context("Missing executable directory")?;
        // Keep the two-hash journal compatible with earlier rollback targets.
        // Its presence commits the staged policy to the same recovery decision.
        managed::write_policy(&self.policy, channel)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        write!(file, "{before} {after}")?;
        file.as_file().sync_all()?;
        file.persist_noclobber(&self.pending)?;
        Ok(())
    }

    // True only when the executable already changed and we completed the
    // receipt. An interrupted preparation leaves the request safe to retry.
    fn recover(&mut self, active: &str) -> Result<bool> {
        let incoming = self.incoming.try_exists()?;
        if !self.pending.try_exists()? {
            ensure!(
                !incoming,
                "Unexpected backup at {}",
                self.incoming.display()
            );
            return Ok(false);
        }
        let pair = super::read_text(fs::File::open(&self.pending)?, RECEIPT_BYTES)?;
        let (before, after) = pair.split_once(' ').context("Invalid pending update")?;
        ensure!(
            [before, after]
                .iter()
                .all(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                && (active == before || active == after),
            "The installation does not match its pending update"
        );
        if incoming {
            ensure!(
                digest(&self.incoming)? == before,
                "Pending backup checksum mismatch"
            );
            if active == before {
                fs::remove_file(&self.incoming)?;
            } else {
                fs::rename(&self.incoming, &self.backup)?;
            }
        } else if active == after {
            ensure!(
                digest(&self.backup)? == before,
                "Previous executable checksum mismatch"
            );
        }
        if active == after {
            self.receipt.rewind()?;
            self.receipt.set_len(0)?;
            self.receipt.write_all(pair.as_bytes())?;
            self.receipt.sync_all()?;
        }
        if self.policy.try_exists()? {
            if active == after {
                fs::rename(&self.policy, self.policy.with_file_name(managed::CHANNEL))?;
            } else {
                fs::remove_file(&self.policy)?;
            }
        }
        fs::remove_file(&self.pending)?;
        Ok(active == after)
    }
}

pub(super) fn recover_pending(exe: &Path) -> Result<()> {
    let dir = exe.parent().context("Missing executable directory")?;
    if dir.join(".propolis.rollback.tmp").try_exists()? {
        let mut activation = Activation::lock(dir)?;
        let _gate = managed::exclusive(dir)?;
        activation.recover(&digest(exe)?)?;
    }
    Ok(())
}

// Verified installers call this on both initial installation and reuse.
pub fn configure(channel: &str) -> Result<()> {
    ensure!(
        channel == "latest" || channel == VERSION,
        "Unexpected installation version"
    );
    let exe = env::current_exe()?;
    let dir = exe.parent().context("Missing executable directory")?;
    let mut activation = Activation::lock(dir)?;
    let _gate = managed::exclusive(dir)?;
    if activation.pending.try_exists()? {
        activation.recover(&digest(&exe)?)?;
    }
    managed::track(
        dir,
        if channel == "latest" {
            "latest"
        } else {
            "pinned"
        },
    )
}

pub fn update(
    pin: Option<String>,
    rollback: bool,
    project: &Path,
    automatic: bool,
) -> Result<Value> {
    let current = env::current_exe()?;
    let dir = current.parent().context("Missing executable directory")?;
    let name = format!("propolis{}", env::consts::EXE_SUFFIX);
    ensure!(
        current.file_name() == Some(name.as_ref()),
        "Rename the downloaded file to {name} or use the release installer before updating."
    );
    let path = serde_json::to_value(&current)?;
    let skills = |text: &str| env::home_dir().map(|home| super::refresh(&home, text));
    let mut activation = Activation::lock(dir)?;
    let policy = if rollback || !matches!(pin.as_deref(), None | Some("latest")) {
        "pinned"
    } else {
        "latest"
    };
    let unchanged = || -> Result<Value> {
        let _gate = managed::exclusive(dir)?;
        managed::track(dir, policy)?;
        Ok(
            json!({"status":"current","version":VERSION,"executable":path,"drained":[],"skills":(!automatic).then(||skills(&super::bundled()))}),
        )
    };
    ensure!(
        version(&current)? == VERSION,
        "The installation changed. Run the new Propolis client."
    );
    let active = digest(&current)?;
    let recovered_switch = {
        let _gate = managed::exclusive(dir)?;
        let recovered = activation.recover(&active)?;
        if automatic && !recovered {
            managed::claim(dir)?;
        }
        recovered
    };
    if recovered_switch {
        // A retry of --rollback would immediately switch back. Even a
        // default update could undo an offline downgrade by fetching latest.
        return Ok(json!({
            "status":"recovered","version":VERSION,"executable":path,"drained":[],
            "skills":skills(&super::bundled()),
            "hint":"Finished the interrupted switch. No additional update or rollback was performed. Repeat the command only if you intend another change."
        }));
    }

    let stage = tempfile::tempdir_in(dir)?;
    let staged = stage.path().join(&name);
    let next = if rollback {
        restore(
            &activation.backup,
            &staged,
            &mut activation.receipt,
            &active,
        )?;
        let target = version(&staged)?;
        check_destination(&target)?;
        target
    } else {
        let target = match pin.as_deref() {
            None | Some("latest") => {
                let latest = installer(stage.path(), "latest", true)?;
                if release(&latest)? <= release(VERSION)? {
                    return unchanged();
                }
                latest
            }
            Some(pin) => pin.strip_prefix('v').unwrap_or(pin).into(),
        };
        check_destination(&target)?;
        if target == VERSION {
            return unchanged();
        }
        installer(stage.path(), &target, false)?;
        ensure!(
            version(&staged)? == target,
            "Downloaded executable does not match release {target}"
        );
        target
    };
    let hash = digest(&staged)?;
    if hash == active {
        return unchanged();
    }

    let downgrade = release(&next)? < release(VERSION)?;
    let schema = if downgrade {
        check_destination(&next)?;
        let mut command = Command::new(&staged);
        command.arg("schema");
        let output = propolis::run_update(command, PROBE)
            .context("Cannot inspect the target workspace schema")?;
        let version = serde_json::from_str::<Value>(&output)?["x-propolis-workspace-schema"]
            .as_i64()
            .context("Unknown target workspace schema")?;
        Some(version)
    } else {
        None
    };
    let guide = candidate_guide(&staged, stage.path())?;
    // No project was touched during download, verification or startup checks.
    let mut recovered = Vec::new();
    let mut projects = std::collections::BTreeSet::new();
    let mut preflight = |dir: &Path| -> Result<()> {
        if let Some(target) = schema {
            let dir = propolis::transport::project_path(dir)?;
            if projects.insert(dir.clone())
                && let Some(copy) = propolis::portable::rollback_copy(&dir, target)?
            {
                recovered.push((dir, copy));
            }
        }
        Ok(())
    };
    preflight(project)?;
    let _gate = managed::exclusive(dir)?;
    let mut guard = propolis::transport::prepare_update(&current, preflight)?;
    ensure!(
        digest(&current)? == active,
        "Installation changed during the update. Run the new client."
    );
    if schema.is_some() {
        for dir in projects {
            let workspace = recovered
                .iter()
                .find(|(root, _)| *root == dir)
                .map_or(dir.as_path(), |(_, copy)| copy.path());
            propolis::portable::check_downgrade(workspace, &staged, &next)
                .with_context(|| format!("Cannot switch to Propolis {next} for {}. Keep the current version or install separately", dir.display()))?;
        }
    }
    activation.prepare(&active, &hash, policy)?;
    if let Err(err) = replace(&current, &staged, &activation.incoming) {
        activation.recover(&digest(&current)?)?;
        return Err(err).context("Replacing the Propolis executable");
    }
    let drained = guard.activated();
    let recovered: Vec<_> = recovered
        .into_iter()
        .map(|(project, copy)| json!({"project":project,"recovered":copy.keep()}))
        .collect();
    activation
        .recover(&hash)
        .context("Propolis changed. Run update again to finish saving the rollback")?;
    Ok(json!({
        "status":if rollback { "rolled-back" } else { "updated" },
        "executable":path,"version":next,"previousVersion":VERSION,"drained":drained,
        "recoveredProjects":recovered,"skills":skills(&guide),"hint":"Restart long-lived clients and agent sessions to load the updated guide."
    }))
}

#[cfg(unix)]
fn replace(current: &Path, staged: &Path, backup: &Path) -> Result<()> {
    let copy = staged.with_file_name("previous");
    fs::copy(current, &copy)?;
    fs::rename(copy, backup)?;
    fs::rename(staged, current)?;
    Ok(())
}

#[cfg(windows)]
fn replace(current: &Path, staged: &Path, backup: &Path) -> Result<()> {
    use std::{os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    // SAFETY: Each UTF-16 path is nul-terminated and alive for this
    // synchronous call. Windows can replace a running image with a backup.
    let ok = unsafe {
        ReplaceFileW(
            wide(current).as_ptr(),
            wide(staged).as_ptr(),
            wide(backup).as_ptr(),
            0,
            ptr::null(),
            ptr::null(),
        )
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        // Windows can move the old file to backup before a rename fails.
        if !current.try_exists()? && backup.try_exists()? {
            fs::rename(backup, current)?;
        }
        return Err(error.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stalled_probe_times_out() {
        #[cfg(windows)]
        let (program, args) = (
            "powershell.exe",
            &["-NoProfile", "-Command", "Start-Sleep 30"][..],
        );
        #[cfg(unix)]
        let (program, args) = ("sleep", &["30"][..]);
        let mut command = Command::new(program);
        command.args(args);
        let error = propolis::run_update(command, Duration::from_millis(250)).unwrap_err();
        assert!(format!("{error:#}").contains("Update subprocess timed out"));
    }

    #[test]
    fn compare_releases_numerically() -> Result<()> {
        assert!(release("0.10.0")? > release("0.9.99")?);
        assert!(release("0.4.0")? > release("0.3.0")?);
        for version in ["", "1.0", "1.2.3.4", "1.2.3-preview", "1.+2.3"] {
            assert!(release(version).is_err());
        }
        assert!(check_destination("0.3.999").is_err());
        assert!(check_destination("0.4.1").is_err());
        check_destination("0.5.0")?;
        check_destination("1.0.0")?;
        Ok(())
    }

    #[test]
    fn interrupted_switch_keeps_one_verified_rollback() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let current = dir.join("propolis");
        let candidate = dir.join("download");
        let restored = dir.join("restored");
        fs::write(&current, "active")?;
        fs::write(&candidate, "next")?;
        let active = digest(&current)?;
        let next = digest(&candidate)?;
        let mut switch = Activation::lock(dir)?;
        fs::write(&switch.backup, "prior")?;
        write!(switch.receipt, "{} {active}", digest(&switch.backup)?)?;

        managed::track(dir, "latest")?;
        // A failed rename must not destroy the prior rollback.
        switch.prepare(&active, &next, "pinned")?;
        fs::copy(&current, &switch.incoming)?;
        drop(switch);
        let mut switch = Activation::lock(dir)?;
        assert!(!switch.recover(&active)?);
        assert_eq!(fs::read_to_string(dir.join(managed::CHANNEL))?, "latest");
        restore(&switch.backup, &restored, &mut switch.receipt, &active)?;
        assert_eq!(fs::read_to_string(&restored)?, "prior");

        // Recover after replacement, including a second interruption while
        // saving the receipt after the backup had already been promoted.
        switch.prepare(&active, &next, "pinned")?;
        replace(&current, &candidate, &switch.incoming)?;
        drop(switch);
        let mut switch = Activation::lock(dir)?;
        assert!(switch.recover(&digest(&current)?)?);
        assert_eq!(fs::read_to_string(dir.join(managed::CHANNEL))?, "pinned");
        restore(&switch.backup, &restored, &mut switch.receipt, &next)?;
        assert_eq!(fs::read_to_string(&restored)?, "active");
        switch.prepare(&active, &next, "pinned")?;
        switch.receipt.set_len(10)?;
        drop(switch);
        let mut switch = Activation::lock(dir)?;
        assert!(switch.recover(&next)?);
        assert!(!switch.recover(&next)?);
        restore(&switch.backup, &restored, &mut switch.receipt, &next)?;
        assert_eq!(fs::read_to_string(&restored)?, "active");
        assert!(!switch.pending.exists() && !switch.incoming.exists());
        Ok(())
    }

    #[test]
    fn one_backup_can_only_restore_its_matching_installation() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let current = tmp.path().join("propolis");
        let staged = tmp.path().join("download");
        let backup = tmp.path().join("backup");
        let state = tmp.path().join("receipt");
        fs::write(&current, "old")?;
        fs::write(&staged, "new")?;
        let mut locked = receipt(&state)?;
        assert!(receipt(&state).is_err());
        let old = digest(&current)?;
        let new = digest(&staged)?;
        let mut switch = Activation::lock(tmp.path())?;
        fs::write(&switch.pending, format!("{old} {new}x"))?;
        assert!(switch.recover(&new).is_err());
        assert!(switch.pending.is_file());
        assert_eq!(switch.receipt.metadata()?.len(), 0);
        replace(&current, &staged, &backup)?;
        write!(locked, "{old} {new}")?;
        drop(locked);
        assert_eq!(digest(&current)?, new);
        assert_eq!(digest(&backup)?, old);
        assert!(restore(&backup, &staged, &mut receipt(&state)?, &old).is_err());
        fs::write(&backup, "damage")?;
        assert!(restore(&backup, &staged, &mut receipt(&state)?, &new).is_err());
        assert_eq!(digest(&current)?, new);
        fs::write(&backup, "old")?;
        restore(&backup, &staged, &mut receipt(&state)?, &new)?;
        replace(&current, &staged, &backup)?;
        assert_eq!(digest(&current)?, old);
        assert_eq!(digest(&backup)?, new);
        Ok(())
    }
}
