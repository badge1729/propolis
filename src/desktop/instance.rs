//! One viewer per installation and Windows sign-in. Closing a window leaves
//! its sign-in marker intact. A manual launch can always open it again.
use crate::transport::{catalog::catalog, publish};
use anyhow::Result;
use std::{
    env,
    fs::{self, File},
    io::{self, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::HANDLE,
    Security::{GetTokenInformation, TOKEN_STATISTICS, TokenStatistics},
    System::Threading::CREATE_NO_WINDOW,
};

fn sign_in() -> io::Result<String> {
    let mut stats = TOKEN_STATISTICS::default();
    let mut used = 0;
    // SAFETY: -4 is the current-process token pseudo-handle. The buffer
    // is a writable TOKEN_STATISTICS and lives through the synchronous call.
    let ok = unsafe {
        GetTokenInformation(
            -4isize as HANDLE,
            TokenStatistics,
            (&mut stats as *mut TOKEN_STATISTICS).cast(),
            size_of_val(&stats) as u32,
            &mut used,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let id = stats.AuthenticationId;
    Ok(format!("{:08x}{:08x}", id.HighPart, id.LowPart))
}

pub(super) struct Instance {
    path: PathBuf,
    pub(super) activate: PathBuf,
}

// Bridge the interval between admitting an automatic launch and the child
// taking the viewer lease. If the host fails, retry on a later agent call.
const RETRY_AFTER: Duration = Duration::from_secs(60);

impl Instance {
    pub(super) fn current() -> Result<Self> {
        Ok(Self::new(catalog(&env::current_exe()?)?, &sign_in()?))
    }

    fn new(index: PathBuf, sign_in: &str) -> Self {
        let path = index.with_extension(format!("{sign_in}.viewer"));
        let activate = path.with_extension("activate");
        Self { path, activate }
    }

    fn enabled(&self) -> bool {
        !self.path.with_extension("shown").exists()
    }

    fn lease(&self) -> Result<Option<File>> {
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&self.path)?;
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => Ok(Some(file)),
            Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn reserve_launch(&self) -> Result<bool> {
        if !self.enabled() {
            return Ok(false);
        }
        let Some(mut file) = self.lease()? else {
            return Ok(false);
        };
        // Recheck dismissal under the same lock used by the running viewer.
        // A nonempty lease file records the last launch attempt. Manual
        // launches ignore this timestamp, and only readiness marks it shown.
        let meta = file.metadata()?;
        if !self.enabled()
            || (meta.len() != 0
                && meta
                    .modified()?
                    .elapsed()
                    .is_ok_and(|age| age < RETRY_AFTER))
        {
            return Ok(false);
        }
        file.write_all(b"1")?;
        Ok(true)
    }

    /// Claim before unpacking or spawning WebView2. A losing automatic
    /// launch must never focus or change the user's existing selection.
    pub(super) fn claim(&self, automatic: bool) -> Result<Option<File>> {
        let Some(file) = self.lease()? else {
            return Ok(None);
        };
        if automatic && !self.enabled() {
            return Ok(None);
        }
        remove(&self.activate)?;
        Ok(Some(file))
    }

    fn rearm(&self) -> Result<()> {
        // Enabling automatic launches while viewing must respect a later close.
        if let Some(lease) = self.lease()? {
            lease.set_len(0)?;
            remove(&self.path.with_extension("shown"))?;
        }
        Ok(())
    }
}

pub fn set_auto(enabled: bool) -> Result<()> {
    let index = catalog(&env::current_exe()?)?;
    if enabled {
        Instance::new(index.clone(), &sign_in()?).rearm()?;
        remove(&index.with_extension("no-ui"))?;
    } else {
        publish(&index.with_extension("no-ui"), b"")?;
    }
    Ok(())
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

pub(super) fn allowed() -> Result<bool> {
    Ok(env::var_os("PROPOLIS_NO_UI").is_none()
        && env::var_os("CI").is_none()
        && !catalog(&env::current_exe()?)?
            .with_extension("no-ui")
            .try_exists()?)
}

pub fn agent_opened(project: &Path, root: Uuid) {
    // UI availability is never a prerequisite for an agent request.
    let Ok(true) = allowed() else {
        return;
    };
    let Ok(viewer) = Instance::current() else {
        return;
    };
    if matches!(viewer.reserve_launch(), Ok(true))
        && let Ok(exe) = env::current_exe()
    {
        let _ = Command::new(exe)
            .args(["ui", "--automatic", "--project"])
            .arg(project)
            .arg("--root")
            .arg(root.to_string())
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automatic_admission_precedes_spawn_and_failed_launches_back_off() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.projects");
        let a = Instance::new(path.clone(), "login");
        let b = Instance::new(path, "login");
        assert!(a.reserve_launch()?);
        assert!(!b.reserve_launch()?);
        let viewer = a.claim(true)?.unwrap();
        assert!(!b.reserve_launch()?);
        drop(viewer);
        assert!(!b.reserve_launch()?);
        assert!(b.claim(false)?.is_some());
        // Age the failed attempt without a real-time sleep.
        b.lease()?
            .unwrap()
            .set_modified(std::time::SystemTime::now() - RETRY_AFTER)?;
        assert!(a.reserve_launch()?);
        assert!(!b.reserve_launch()?);
        b.rearm()?;
        assert!(a.reserve_launch()?);
        super::super::bridge::mark_shown(&a.activate)?;
        assert!(!b.reserve_launch()?);
        Ok(())
    }

    #[test]
    fn only_one_viewer_and_manual_reopen_after_dismissal() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let index = dir.path().join("test.projects");
        let viewer = Instance::new(index.clone(), &sign_in()?);
        let other = Instance::new(index.clone(), &sign_in()?);
        let first = viewer.claim(true)?.unwrap();
        assert!(other.claim(true)?.is_none());
        assert!(other.claim(false)?.is_none());
        // The first host failed to initialize. A retry is allowed.
        drop(first);
        let second = other.claim(true)?.unwrap();
        super::super::bridge::mark_shown(&other.activate)?;
        viewer.rearm()?;
        assert!(!viewer.enabled());
        drop(second);
        assert!(other.claim(true)?.is_none());
        assert!(other.claim(false)?.is_some());
        viewer.rearm()?;
        assert!(other.claim(true)?.is_some());
        assert!(Instance::new(index, "next-login").claim(true)?.is_some());
        Ok(())
    }
}
