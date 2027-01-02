//! A stable lease protects live clients across policy changes. The channel
//! file is replaceable and records the time of the last update attempt.
use anyhow::{Context, Result, ensure};
use std::{
    env,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    time::Duration,
};

pub(super) const CHANNEL: &str = ".propolis-channel";

pub(super) fn track(dir: &Path, channel: &str) -> Result<()> {
    write_policy(&dir.join(CHANNEL), channel)
}

pub(super) fn write_policy(path: &Path, channel: &str) -> Result<()> {
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().context("Missing installation directory")?)?;
    file.write_all(channel.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

fn channel(dir: &Path) -> Result<String> {
    let path = dir.join(CHANNEL);
    ensure!(path.symlink_metadata()?.is_file(), "Invalid update channel");
    super::read_text(File::open(path)?, 64)
}

fn gate(dir: &Path) -> Result<File> {
    let path = dir.join(".propolis.sessions");
    if let Ok(meta) = path.symlink_metadata() {
        ensure!(meta.is_file(), "Invalid session lock");
    }
    Ok(File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?)
}

pub(super) fn exclusive(dir: &Path) -> Result<File> {
    let file = gate(dir)?;
    fs2::FileExt::try_lock_exclusive(&file)
        .context("Another session is using Propolis. Close it before updating")?;
    Ok(file)
}

fn default_bin() -> Result<PathBuf> {
    Ok(env::home_dir()
        .filter(|p| p.is_absolute())
        .context("Missing home")?
        .join(".local/bin"))
}

fn runtime(plugin: &Path) -> Result<PathBuf> {
    let current = env::current_exe()?.canonicalize()?;
    let name = format!("propolis{}", env::consts::EXE_SUFFIX);
    ensure!(
        current == plugin.join("bin").join(&name).canonicalize()?,
        "External runtime"
    );
    let dir = default_bin()?;
    fs::create_dir_all(&dir)?;
    let exe = dir.join(name);
    if !exe.try_exists()? {
        // Concurrent hosts may both start for the first time. Publish a complete
        // copy, never replace an existing CLI or link back into a plugin cache.
        let file = tempfile::NamedTempFile::new_in(&dir)?;
        fs::copy(&current, file.path())?;
        match file.persist_noclobber(&exe) {
            Ok(_) => track(&dir, "latest")?,
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
    }
    ensure!(
        exe.symlink_metadata()?.is_file() && exe.canonicalize()? != current,
        "Invalid runtime"
    );
    Ok(exe)
}

// Source checkouts, read-only profiles and unmanaged executables retain the
// standalone behavior. Never retry a session after it may have consumed stdin.
pub fn plugin() -> Option<Result<ExitCode>> {
    let root = env::var_os("PROPOLIS_PLUGIN_ROOT")?;
    let exe = runtime(Path::new(&root)).ok()?;
    let dir = exe.parent()?;
    if let Err(err) = super::update::recover_pending(&exe) {
        return Some(Err(err));
    }
    let policy = channel(dir).ok()?;
    match policy.as_str() {
        "latest" | "retry" => Some(launch(exe, false)),
        "pinned" => Some(launch(exe, true)),
        _ => None,
    }
}

fn launch(exe: PathBuf, pinned: bool) -> Result<ExitCode> {
    // Older updaters can restore the binary without knowing about channels.
    // A pin describes the policy. Only the executable knows its version.
    if pinned {
        let version = super::update::version(&exe)?;
        ensure!(
            super::update::release(&version)? >= [0, 5, 2],
            "The shared CLI is pinned to {version}. This plugin requires Propolis 0.5.2 or newer."
        );
    }
    let mut cmd = Command::new(exe);
    cmd.args(env::args_os().skip(1));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(cmd.exec().into())
    }
    #[cfg(windows)]
    {
        Ok(if cmd.status()?.success() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        })
    }
}

fn due(dir: &Path) -> Result<bool> {
    let seconds = match channel(dir)?.as_str() {
        "latest" => 86400,
        "retry" => 900,
        _ => return Ok(false),
    };
    let modified = dir.join(CHANNEL).metadata()?.modified()?;
    Ok(modified.elapsed().unwrap_or(Duration::MAX) >= Duration::from_secs(seconds))
}

fn enabled() -> bool {
    env::var_os("PROPOLIS_AUTO_UPDATE").is_none_or(|v| v != "0")
}

pub struct Session {
    exe: PathBuf,
    lease: File,
}

impl Session {
    pub fn enter() -> Result<Option<Self>> {
        let exe = env::current_exe()?;
        let dir = exe.parent().context("Missing executable directory")?;
        if exe.file_name() != Some(format!("propolis{}", env::consts::EXE_SUFFIX).as_ref()) {
            return Ok(None);
        }
        super::update::recover_pending(&exe)?;
        let path = dir.join(CHANNEL);
        if !path.try_exists()? {
            // Only adopt a previous install when the CLI itself is running.
            let Ok(home) = default_bin() else {
                return Ok(None);
            };
            if home.canonicalize().ok().as_deref() != Some(dir.canonicalize()?.as_path()) {
                return Ok(None);
            }
            if let Ok(mut file) = File::create_new(&path) {
                file.write_all(b"latest")?;
            }
            if !path.try_exists()? {
                return Ok(None);
            }
        }
        let lease = gate(dir)?;
        fs2::FileExt::try_lock_shared(&lease)
            .context("Propolis is switching versions. Retry shortly")?;
        Ok(Some(Self { exe, lease }))
    }

    pub fn finish(self) {
        let dir = self.exe.parent().unwrap();
        if !enabled() || !due(dir).unwrap_or(false) {
            return;
        }
        drop(self.lease);
        let mut cmd = Command::new(&self.exe);
        cmd.current_dir(self.exe.parent().unwrap())
            .args(["update", "--automatic"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        // The invoking client exits immediately. An offline or restricted
        // host must never lose the result of a successful workspace command.
        let _ = cmd.spawn();
    }
}

// Called under the installer lock. A successful check or activation replaces
// the short retry interval with the normal daily interval.
pub(super) fn claim(dir: &Path) -> Result<()> {
    ensure!(
        enabled() && due(dir)?,
        "Automatic update is disabled or not due"
    );
    track(dir, "retry")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_changes_never_replace_the_session_lock() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let client = gate(dir)?;
        fs2::FileExt::lock_shared(&client)?;
        for mode in ["latest", "pinned", "retry"] {
            track(dir, mode)?;
            assert!(exclusive(dir).is_err());
            let file = File::options().write(true).open(dir.join(CHANNEL))?;
            file.set_modified(std::time::SystemTime::now() - Duration::from_secs(3600))?;
            assert_eq!(due(dir)?, mode == "retry");
            file.set_modified(std::time::SystemTime::UNIX_EPOCH)?;
            assert_eq!(due(dir)?, mode != "pinned");
        }
        drop(client);
        let switch = exclusive(dir)?;
        assert!(fs2::FileExt::try_lock_shared(&gate(dir)?).is_err());
        drop(switch);
        Ok(())
    }
}
