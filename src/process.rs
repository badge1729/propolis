//! Child process ownership shared by experiments and the Lean worker.
use std::{
    io,
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
};

/// A supervised subprocess, including its descendants. Dropping the handle
/// terminates the tree and reaps the process, including on an early error.
pub(crate) struct Group {
    child: Child,
    #[cfg(windows)]
    job: Option<std::os::windows::io::OwnedHandle>,
    #[cfg(unix)]
    group: Option<i32>,
}

impl Group {
    /// Capture both streams before handing ownership to independent readers.
    pub(crate) fn piped(cmd: &mut Command) -> io::Result<(Self, ChildStdout, ChildStderr)> {
        let mut group = Self::spawn(cmd.stdout(Stdio::piped()).stderr(Stdio::piped()))?;
        let out = group.child.stdout.take().expect("piped stdout");
        let err = group.child.stderr.take().expect("piped stderr");
        Ok((group, out, err))
    }

    pub(crate) fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }

    pub(crate) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let status = self.child.try_wait()?;
        // Descendants can keep inherited pipes open after the parent exits.
        // Stop them before any reader waits for EOF.
        if status.is_some() {
            self.stop_tree();
        }
        Ok(status)
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.stop_tree();
        // Also covers partial startup failures before the group was assigned.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(unix)]
impl Group {
    fn spawn(command: &mut Command) -> io::Result<Self> {
        use std::os::unix::process::CommandExt;
        let child = command.process_group(0).spawn()?;
        Ok(Self {
            group: Some(child.id() as i32),
            child,
        })
    }
    pub(crate) fn stop_tree(&mut self) {
        if let Some(id) = self.group.take() {
            // SAFETY: the child was started as leader of a new process group.
            unsafe {
                libc::kill(-id, libc::SIGKILL);
            }
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    };
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::{Diagnostics::ToolHelp::*, JobObjects::*, Threading::*},
    };

    fn create_job() -> io::Result<OwnedHandle> {
        // SAFETY: Both parameters are optional. A new unnamed job returns
        // a uniquely owned, non-inheritable handle or null on failure.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: The successful call above transfers ownership to us once.
        let job = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: The job and the initialized limits structure both live
        // throughout this call; the information class and buffer size match.
        let ok = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of_val(&limits) as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    // Rust 1.95 predates stable ChildExt::main_thread_handle. Identify the
    // suspended child's only thread using the Windows snapshot APIs.
    fn resume(child: &Child) -> io::Result<()> {
        // SAFETY: The thread snapshot API ignores the optional process ID.
        let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: A successful snapshot is an owned CloseHandle handle.
        let snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        // SAFETY: `entry` is sized for THREADENTRY32 and writable. The
        // snapshot remains alive until the end of enumeration.
        let mut ok = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
        while ok != 0 {
            if entry.th32OwnerProcessID == child.id() {
                // SAFETY: Open by numeric ID, requesting only resume rights.
                let raw = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                if raw.is_null() {
                    return Err(io::Error::last_os_error());
                }
                // SAFETY: OpenThread transferred a non-null handle to us.
                let thread = unsafe { OwnedHandle::from_raw_handle(raw) };
                // SAFETY: The owned thread has resume rights and stays open for this call.
                if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                    return Err(io::Error::last_os_error());
                }
                return Ok(());
            }
            // Windows may shorten dwSize on return.
            entry.dwSize = size_of::<THREADENTRY32>() as u32;
            // SAFETY: The snapshot is live and entry again exposes the full buffer.
            ok = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
        }
        Err(io::Error::last_os_error())
    }

    impl Group {
        pub(super) fn spawn(command: &mut Command) -> io::Result<Self> {
            let job = create_job()?;
            let handle = job.as_raw_handle();
            // Do not allow a child to fork before it belongs to the job.
            // Put it under our Drop guard before the first fallible OS call.
            let child = command
                .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
                .spawn()?;
            let process = Self {
                child,
                job: Some(job),
            };
            // SAFETY: The job and child process handles are both owned by
            // `process` for this call. Windows borrows, never consumes them.
            if unsafe { AssignProcessToJobObject(handle, process.child.as_raw_handle()) } == 0 {
                return Err(io::Error::last_os_error());
            }
            resume(&process.child)?;
            Ok(process)
        }

        pub(crate) fn stop_tree(&mut self) {
            drop(self.job.take());
        }
    }
}

use anyhow::{Context, Result, bail, ensure};
use std::{
    io::Read,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};
const POLL: Duration = Duration::from_millis(25);
/// Run an installer or candidate probe with the same bounded output and
/// process-tree lifetime as the verifier.
#[doc(hidden)]
pub fn run_update(command: Command, timeout: Duration) -> Result<String> {
    capture(
        command,
        &Deadline {
            phase: Phase::Update,
            cancel: &AtomicBool::new(false),
            end: Instant::now()
                .checked_add(timeout)
                .context("Invalid update timeout")?,
        },
    )
}

pub(crate) fn capture(mut cmd: Command, deadline: &Deadline) -> Result<String> {
    const LIMIT: usize = 1024 * 1024;
    let mut streams = [Vec::new(), Vec::new()];
    let status = Group::run(cmd.stdin(Stdio::null()), deadline, |err, bytes| {
        let dest = &mut streams[err as usize];
        let n = LIMIT.saturating_sub(dest.len()).min(bytes.len());
        if dest.len() <= LIMIT {
            dest.extend_from_slice(&bytes[..n]);
            if n < bytes.len() {
                dest.extend_from_slice(b"\n[output truncated]");
            }
        }
        Ok(())
    })
    .with_context(|| format!("Launching {}", cmd.get_program().to_string_lossy()))?;
    let [stdout, stderr] = streams.map(|s| String::from_utf8_lossy(&s).into_owned());
    ensure!(
        status.success(),
        "{} failed ({status}): {}{}",
        cmd.get_program().to_string_lossy(),
        stderr.trim(),
        stdout.trim()
    );
    Ok(stdout)
}

pub(crate) fn unpack(
    dir: &std::path::Path,
    release: &str,
    name: &str,
    sha256: &str,
    deadline: &Deadline,
) -> Result<()> {
    let mut download = Command::new("curl");
    download
        .current_dir(dir)
        .args([
            "-q",
            "-fsSL",
            "--proto",
            "=https",
            "--max-filesize",
            "33554432",
            "-o",
            name,
        ])
        .arg(format!("https://github.com/{release}/{name}"));
    capture(download, deadline).context("Downloading release archive with curl")?;
    ensure!(
        crate::file_digest(&dir.join(name))? == sha256,
        "release archive checksum mismatch"
    );
    let mut extract = Command::new("tar");
    extract.current_dir(dir).args(["-xf", name]);
    capture(extract, deadline).context("Extracting release archive with tar")?;
    Ok(())
}

pub(crate) enum Phase<'a> {
    Program(u64),
    Publication(&'a dyn Fn() -> bool),
    Setup,
    Update,
    Lean(&'static str),
}
pub(crate) struct Deadline<'a> {
    pub cancel: &'a AtomicBool,
    pub end: Instant,
    pub phase: Phase<'a>,
}

impl Deadline<'_> {
    /// Forward only the unused budget to a child operation with a millisecond API.
    pub fn remaining_ms(&self) -> Result<u64> {
        self.check()?;
        let ms = self
            .end
            .saturating_duration_since(Instant::now())
            .as_millis();
        Ok(u64::try_from(ms.max(1))?)
    }

    pub fn check(&self) -> Result<()> {
        let program = matches!(self.phase, Phase::Program(_) | Phase::Publication(_));
        if self.cancel.load(Ordering::Acquire)
            || matches!(self.phase, Phase::Publication(cancelled) if cancelled())
        {
            bail!(if program {
                "Cancelled"
            } else {
                "Lean check cancelled"
            });
        }
        if Instant::now() >= self.end {
            match self.phase {
                Phase::Publication(_) => bail!(
                    "Publication build timed out. Check the dependency and typesetting tools."
                ),
                Phase::Program(ms) => bail!("Time limit exceeded ({ms} ms)"),
                Phase::Update => bail!("Update subprocess timed out"),
                Phase::Setup => bail!(
                    "Lean toolchain setup timed out. Check the selected toolchain and network access."
                ),
                Phase::Lean(name) => bail!("Lean check timed out during {name}."),
            }
        }
        Ok(())
    }

    pub fn recv<T>(&self, rx: &Receiver<T>) -> Result<T> {
        loop {
            self.check()?;
            let remaining = self.end.saturating_duration_since(Instant::now());
            match rx.recv_timeout(POLL.min(remaining)) {
                Ok(v) => {
                    self.check()?;
                    return Ok(v);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(mpsc::RecvTimeoutError::Disconnected) => bail!("Lean worker disconnected"),
            }
        }
    }

    pub fn wait(&self, process: &mut Group) -> Result<ExitStatus> {
        loop {
            self.check()?;
            if let Some(status) = process.try_wait()? {
                return Ok(status);
            }
            thread::sleep(POLL.min(self.end.saturating_duration_since(Instant::now())));
        }
    }
}

// Bound producer memory as well as the bytes retained by the consumer.
type Chunk = (bool, io::Result<Vec<u8>>);

fn collect(
    mut stream: impl Read + Send + 'static,
    err: bool,
    tx: SyncSender<Chunk>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("process-output".into())
        .spawn(move || {
            let mut buf = [0; 8192];
            loop {
                match stream.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx.send((err, Ok(buf[..n].to_vec()))).is_err() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        let _ = tx.send((err, Err(e)));
                        break;
                    }
                }
            }
        })?;
    Ok(())
}

impl Group {
    /// Single-use processes share the same exit, cancellation and pipe lifecycle.
    /// The caller decides whether excess output is fatal or merely truncated.
    pub(crate) fn run(
        command: &mut Command,
        budget: &Deadline,
        mut consume: impl FnMut(bool, &[u8]) -> Result<()>,
    ) -> Result<ExitStatus> {
        budget.check()?;
        let (mut process, stdout, stderr) =
            Group::piped(command).context("Starting child process")?;
        let (tx, rx) = mpsc::sync_channel(8);
        collect(stdout, false, tx.clone())?;
        collect(stderr, true, tx)?;
        let tick = Duration::from_millis(10);
        // The parent can exit with buffered diagnostics pending, or close
        // both pipes before exiting. Reap descendants before waiting for EOF.
        loop {
            budget.check()?;
            process.try_wait()?;
            let delay = tick.min(budget.end.saturating_duration_since(Instant::now()));
            match rx.recv_timeout(delay) {
                Ok((err, bytes)) => {
                    consume(err, &bytes?)?;
                }
                Err(RecvTimeoutError::Disconnected) => return budget.wait(&mut process),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}
