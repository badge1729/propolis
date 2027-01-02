//! One bounded, length-prefixed request per connection. Closing the stream
//! withdraws a wait. A failed connection is never replayed after sending.
use super::{MAX_REPLY, MAX_REQUEST, STARTUP};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    io::{self, Read, Write},
    path::Path,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

// A nonblocking Windows pipe can report zero bytes written when a
// single write cannot fit in its quota. Frame size is independent of that quota.
const BUFFER: usize = 64 * 1024;

#[cfg(unix)]
mod local {
    use super::*;
    use crate::transport::require_private;
    use std::{
        fs,
        os::unix::{
            fs::DirBuilderExt,
            net::{UnixListener, UnixStream},
        },
    };
    pub type Stream = UnixStream;
    // sockaddr_un has a short fixed path limit. Each lease has a random UUID.
    fn directory(inbox: &Path) -> std::path::PathBuf {
        Path::new("/tmp").join(format!(
            "propolis-{}",
            inbox.file_name().unwrap().to_string_lossy()
        ))
    }
    pub fn cleanup(inbox: &Path) {
        let dir = directory(inbox);
        if require_private(&dir).is_ok() {
            let _ = fs::remove_file(dir.join("s"));
            let _ = fs::remove_dir(dir);
        }
    }
    // Give active handlers a chance to release descriptors. Retiring the
    // whole workspace on a temporary accept failure would cancel their jobs.
    fn retry_accept(error: &io::Error) -> bool {
        pending(error)
            || error.kind() == io::ErrorKind::ConnectionAborted
            || matches!(error.raw_os_error(), Some(libc::EMFILE | libc::ENFILE))
    }
    pub struct Listener(UnixListener);
    impl Listener {
        pub fn bind(inbox: &Path) -> Result<Self> {
            let dir = directory(inbox);
            fs::DirBuilder::new().mode(0o700).create(&dir)?;
            let socket = UnixListener::bind(dir.join("s"))?;
            socket.set_nonblocking(true)?;
            Ok(Self(socket))
        }
        pub fn accept(&mut self) -> Result<Option<Stream>> {
            match self.0.accept() {
                Ok((s, _)) => {
                    s.set_nonblocking(true)?;
                    Ok(Some(s))
                }
                Err(e) if retry_accept(&e) => Ok(None),
                Err(e) => Err(e.into()),
            }
        }
    }
    pub fn connect(inbox: &Path, until: Instant) -> Result<Stream> {
        use rustix::{
            event::{PollFd, PollFlags, poll},
            io::Errno,
            net::{self, AddressFamily, SocketAddrUnix, SocketType},
        };
        let dir = directory(inbox);
        require_private(&dir)?;
        let addr = SocketAddrUnix::new(dir.join("s"))?;
        // A full accept queue can block even the initial connect. No request
        // bytes are sent until the connection succeeds within its deadline.
        loop {
            ensure!(
                Instant::now() < until,
                "Timed out connecting to project service"
            );
            #[cfg(target_os = "linux")]
            let fd = net::socket_with(
                AddressFamily::UNIX,
                SocketType::STREAM,
                net::SocketFlags::CLOEXEC | net::SocketFlags::NONBLOCK,
                None,
            )?;
            #[cfg(not(target_os = "linux"))]
            let fd = {
                let fd = net::socket(AddressFamily::UNIX, SocketType::STREAM, None)?;
                rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC)?;
                rustix::io::ioctl_fionbio(&fd, true)?;
                fd
            };
            match net::connect(&fd, &addr) {
                Ok(()) => return Ok(fd.into()),
                Err(Errno::AGAIN) => thread::sleep(Duration::from_millis(2)),
                Err(Errno::INPROGRESS) => {
                    let timeout = until.saturating_duration_since(Instant::now()).try_into()?;
                    let mut poll_fd = [PollFd::new(&fd, PollFlags::OUT)];
                    ensure!(
                        poll(&mut poll_fd, Some(&timeout))? > 0,
                        "Timed out connecting to project service"
                    );
                    net::sockopt::socket_error(&fd)??;
                    return Ok(fd.into());
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    #[test]
    fn transient_accept_failures_pause_admission() {
        for code in [libc::EINTR, libc::ECONNABORTED, libc::EMFILE, libc::ENFILE] {
            assert!(retry_accept(&io::Error::from_raw_os_error(code)));
        }
        assert!(!retry_accept(&io::Error::from_raw_os_error(libc::EBADF)));
    }

    #[test]
    fn a_redirected_owner_is_not_a_missing_lease() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let owner = dir.path().join("owner");
        assert!(!crate::transport::locked(&owner)?);
        std::os::unix::fs::symlink("missing", &owner)?;
        assert!(crate::transport::locked(&owner).is_err());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn full_socket_queue_respects_the_connect_deadline() -> Result<()> {
        let inbox = std::path::PathBuf::from(uuid::Uuid::new_v4().to_string());
        let mut listener = Listener::bind(&inbox)?;
        rustix::net::listen(&listener.0, 0)?;
        let _first = connect(&inbox, Instant::now() + STARTUP)?;
        let blocked = connect(&inbox, Instant::now() + Duration::from_millis(25));
        assert!(blocked.unwrap_err().to_string().contains("Timed out"));
        assert!(listener.accept()?.is_some());
        let _next = connect(&inbox, Instant::now() + STARTUP)?;
        cleanup(&inbox);
        Ok(())
    }
}

#[cfg(windows)]
mod local {
    use super::*;
    use std::{
        fs::{File, OpenOptions},
        os::windows::io::{AsRawHandle, FromRawHandle},
    };
    use windows_sys::Win32::{
        Foundation::*,
        Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX},
        System::Pipes::*,
    };
    pub type Stream = File;
    // ReadFile on a NOWAIT byte pipe may return zero for an open, empty
    // pipe. Peek distinguishes that state from a disconnected peer.
    pub fn available(s: &Stream) -> io::Result<usize> {
        let mut bytes = 0;
        // SAFETY: The handle is live, the count is writable, no buffer is requested.
        let ok = unsafe {
            PeekNamedPipe(
                s.as_raw_handle(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut bytes,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(bytes as usize)
    }
    fn name(inbox: &Path) -> String {
        format!(
            r"\\.\pipe\propolis-{}",
            inbox.file_name().unwrap().to_string_lossy()
        )
    }
    fn pipe(name: &[u16], first: bool) -> Result<File> {
        super::super::isolated::with_owner_acl(|acl, _, _| {
            let flags = PIPE_ACCESS_DUPLEX
                | if first {
                    FILE_FLAG_FIRST_PIPE_INSTANCE
                } else {
                    0
                };
            // SAFETY: NUL-terminated pipe name and owner-only descriptor live through creation.
            let handle = unsafe {
                CreateNamedPipeW(
                    name.as_ptr(),
                    flags,
                    PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    PIPE_UNLIMITED_INSTANCES,
                    BUFFER as u32,
                    BUFFER as u32,
                    0,
                    acl,
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error().into());
            }
            // SAFETY: Transfer the newly created handle to its sole owner.
            Ok(unsafe { File::from_raw_handle(handle) })
        })
    }
    pub struct Listener {
        name: Vec<u16>,
        next: File,
        pub(super) closing: Vec<(Arc<File>, Instant)>,
    }
    impl Listener {
        pub fn bind(inbox: &Path) -> Result<Self> {
            let name: Vec<_> = name(inbox).encode_utf16().chain([0]).collect();
            Ok(Self {
                next: pipe(&name, true)?,
                name,
                closing: Vec::new(),
            })
        }
        pub fn accept(&mut self) -> Result<Option<File>> {
            self.closing
                .retain(|(pipe, until)| Instant::now() < *until && !closed(pipe));
            // SAFETY: This is a synchronous handle in nonblocking pipe mode.
            if unsafe { ConnectNamedPipe(self.next.as_raw_handle(), std::ptr::null_mut()) } == 0 {
                let err = io::Error::last_os_error();
                match err.raw_os_error().map(|e| e as u32) {
                    Some(ERROR_PIPE_LISTENING) => return Ok(None),
                    Some(ERROR_PIPE_CONNECTED) => (),
                    Some(ERROR_NO_DATA) => {
                        self.next = pipe(&self.name, false)?;
                        return Ok(None);
                    }
                    _ => return Err(err.into()),
                }
            }
            Ok(Some(std::mem::replace(
                &mut self.next,
                pipe(&self.name, false)?,
            )))
        }
    }
    /// A drain must release the executable image as well as the workspace.
    /// Capture the actual peer before closing the pipe, which lets it exit.
    pub fn finish_stop(stream: File) -> Result<()> {
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };
        let mut pid = 0;
        // SAFETY: The connected pipe is owned here and pid is writable.
        if unsafe { GetNamedPipeServerProcessId(stream.as_raw_handle(), &mut pid) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        // The library also supports a service thread in the client's process.
        if pid == std::process::id() {
            return Ok(());
        }
        // SAFETY: Request only permission to wait, while the server still
        // holds the connection and cannot have recycled its process ID.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        // SAFETY: Transfer the new process handle to an RAII owner.
        let process = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) };
        drop(stream);
        // SAFETY: The process handle stays valid for the bounded wait.
        let status = unsafe { WaitForSingleObject(process.as_raw_handle(), 5000) };
        ensure!(
            status == WAIT_OBJECT_0,
            "Workspace stopped, but its process has not exited"
        );
        Ok(())
    }
    pub fn connect(inbox: &Path, until: Instant) -> Result<File> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
        };
        let name = name(inbox);
        let file = loop {
            match OpenOptions::new()
                .read(true)
                .write(true)
                .security_qos_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
                .open(&name)
            {
                Ok(f) => break f,
                Err(e)
                    if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                        && Instant::now() < until =>
                {
                    thread::sleep(Duration::from_millis(2))
                }
                Err(e) => return Err(e.into()),
            }
        };
        // SAFETY: The handle is open and all optional pointers are null.
        if unsafe {
            SetNamedPipeHandleState(
                file.as_raw_handle(),
                &PIPE_NOWAIT,
                std::ptr::null(),
                std::ptr::null(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        Ok(file)
    }
}
#[cfg(unix)]
pub(super) use local::cleanup;
pub(super) use local::{Listener, Stream};

impl Listener {
    // Only short control replies on fresh, nonblocking streams. The admission
    // loop must never wait for a client to read or close its end. Windows
    // requires keeping the server handle alive until the reply is consumed.
    pub(super) fn respond(&mut self, stream: Arc<Stream>, reply: Value) -> io::Result<()> {
        #[cfg(windows)]
        if self.closing.len() >= super::MAX_CLIENTS {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let bytes = serde_json::to_vec(&reply)?;
        let mut writer = &*stream;
        writer.write_all(&(bytes.len() as u32).to_be_bytes())?;
        writer.write_all(&bytes)?;
        #[cfg(windows)]
        self.closing.push((stream, Instant::now() + STARTUP));
        Ok(())
    }
}

fn pending(e: &io::Error) -> bool {
    #[cfg(windows)]
    if e.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_NO_DATA as i32) {
        return true;
    }
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

#[cfg(windows)]
pub(super) fn closed(s: &Stream) -> bool {
    local::available(s).is_err()
}
#[cfg(unix)]
pub(super) fn closed(mut s: &Stream) -> bool {
    !matches!(s.read(&mut [0]),Err(e) if pending(&e))
}

fn send(
    mut stream: impl Write,
    bytes: &[u8],
    until: Instant,
    cancelled: impl Fn() -> bool,
) -> Result<()> {
    for mut rest in [&(bytes.len() as u32).to_be_bytes()[..], bytes] {
        while !rest.is_empty() {
            ensure!(!cancelled(), "Call cancelled before dispatch");
            ensure!(Instant::now() < until, "Timed out sending service frame");
            match stream.write(&rest[..rest.len().min(BUFFER / 2)]) {
                Ok(0) => thread::sleep(Duration::from_millis(1)),
                Ok(n) => rest = &rest[n..],
                Err(e) if pending(&e) => thread::sleep(Duration::from_millis(1)),
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Frame {
    bytes: Vec<u8>,
    size: Option<usize>,
}
impl Frame {
    pub fn receive(&mut self, s: &Stream, limit: usize) -> Result<Option<Value>> {
        self.receive_when(s, limit, |_| true)
    }

    // Leave only the header buffered until the server can admit this body.
    pub fn receive_when(
        &mut self,
        mut s: &Stream,
        limit: usize,
        mut admit: impl FnMut(usize) -> bool,
    ) -> Result<Option<Value>> {
        let mut buf = [0; BUFFER];
        loop {
            let needed = self.size.unwrap_or(4) - self.bytes.len();
            if needed == 0 {
                if self.size.is_some() {
                    return Ok(Some(serde_json::from_slice(&self.bytes)?));
                }
                let size = u32::from_be_bytes(self.bytes[..].try_into()?) as usize;
                ensure!(size > 0 && size <= limit, "Invalid service frame length");
                if !admit(size) {
                    return Ok(None);
                }
                self.bytes.clear();
                self.bytes.try_reserve_exact(size)?;
                self.size = Some(size);
                continue;
            }
            #[cfg(windows)]
            if local::available(s)? == 0 {
                return Ok(None);
            }
            let len = needed.min(buf.len());
            match s.read(&mut buf[..len]) {
                Ok(0) => bail!("Project service disconnected"),
                Ok(n) => self.bytes.extend_from_slice(&buf[..n]),
                Err(e) if pending(&e) => return Ok(None),
                Err(e) => return Err(e.into()),
            }
        }
    }
}

pub(super) fn reply(stream: &Stream, bytes: &[u8]) -> Result<()> {
    let until = Instant::now() + STARTUP;
    send(stream, bytes, until, || false)?;
    // Windows discards buffered pipe bytes when the last server handle closes.
    #[cfg(windows)]
    while !closed(stream) && Instant::now() < until {
        thread::sleep(Duration::from_millis(1))
    }
    Ok(())
}

// A reply can legitimately take longer than the execution timeout, or
// finish earlier with a pending job. Match the workspace wait contract.
fn reply_budget(request: &Value) -> Duration {
    let wait_ms = match request["op"].as_str() {
        Some("finalize") if request["wait"] != false && request.get("waitMs").is_none() => {
            crate::publication_wait_ms(request["timeoutMs"].as_u64())
        }
        Some("events") => request["waitMs"].as_u64().unwrap_or(0).min(60_000),
        Some("job") if request["wait"] != true => 0,
        _ if request["wait"] == false => 0,
        _ => request["waitMs"].as_u64().unwrap_or(crate::JOB_WAIT_MS),
    };
    // Leave independent allowances for dispatch and returning the frame.
    STARTUP * 2 + Duration::from_millis(wait_ms)
}

pub(super) fn exchange(
    inbox: &Path,
    packet: Value,
    timeout: Option<Duration>,
    cancelled: impl Fn() -> bool,
) -> Result<Value> {
    #[cfg(windows)]
    let _lease = if matches!(super::activity(&packet), super::Activity::Work) {
        super::lifetime::enter(inbox)?
    } else {
        None
    };
    let bytes = serde_json::to_vec(&packet)?;
    ensure!(
        bytes.len() <= MAX_REQUEST,
        "Message exceeds {MAX_REQUEST} bytes"
    );
    let start = Instant::now();
    let timeout = timeout.unwrap_or_else(|| reply_budget(&packet["request"]));
    let until = start + timeout.min(STARTUP);
    let stream = local::connect(inbox, until)?;
    ensure!(
        super::locked(&inbox.join("owner"))?,
        "Service stopped before dispatch"
    );
    send(&stream, &bytes, until, &cancelled)?;
    // Long-running checks only need the reply. Release both request copies.
    #[cfg(windows)]
    let stopping = packet["stop"] == true || packet["update"] == "drain";
    drop((bytes, packet));
    let mut frame = Frame::default();
    let mut response = loop {
        if let Some(reply) = frame
            .receive(&stream, MAX_REPLY)
            .context("Service disconnected. Check the recorded state before retrying an edit")?
        {
            break reply;
        }
        ensure!(!cancelled(), "Call cancelled");
        ensure!(
            start.elapsed() < timeout,
            "Timed out waiting for project service. Check history and jobs before retrying an edit."
        );
        thread::sleep(Duration::from_millis(
            if frame.size.is_some() || start.elapsed().as_millis() < 100 {
                1
            } else {
                10
            },
        ));
    };
    #[cfg(windows)]
    if stopping && response["answer"]["status"] == "stopped" {
        local::finish_stop(stream)?;
    } else {
        drop(stream);
    }
    if response.get("error").is_some() {
        return Err(serde_json::from_value::<crate::Failure>(response)?.into());
    }
    ensure!(response.get("answer").is_some(), "Invalid service response");
    Ok(response["answer"].take())
}

#[cfg(test)]
pub(super) fn test_connect(path: &Path) -> Result<Stream> {
    local::connect(path, Instant::now() + STARTUP)
}

#[test]
fn a_cancelled_upload_never_finishes_its_frame() {
    let mut wire = Vec::new();
    let started = std::cell::Cell::new(false);
    let error = send(&mut wire, b"{}", Instant::now() + STARTUP, || {
        started.replace(true)
    })
    .unwrap_err();
    assert!(error.to_string().contains("cancelled before dispatch"));
    assert_eq!(wire, 2_u32.to_be_bytes());
}

#[test]
fn reply_deadline_preserves_long_waits_and_bounds_ordinary_calls() {
    use serde_json::json;
    let allowance = STARTUP * 2;
    assert_eq!(
        reply_budget(&json!({})),
        allowance + Duration::from_millis(crate::JOB_WAIT_MS)
    );
    assert_eq!(
        reply_budget(&json!({"op":"events","waitMs":u64::MAX})),
        allowance + Duration::from_secs(60)
    );
    assert_eq!(
        reply_budget(&json!({"op":"job","wait":true,"waitMs":u64::MAX})),
        allowance + Duration::from_millis(u64::MAX)
    );
    assert_eq!(
        reply_budget(&json!({"op":"check","wait":false,"waitMs":u64::MAX})),
        allowance
    );
    assert_eq!(
        reply_budget(&json!({"op":"finalize","waitMs":0})),
        allowance
    );
    let normal = reply_budget(&json!({"op":"finalize"}));
    assert_eq!(
        normal,
        allowance + Duration::from_secs(3600) + Duration::from_millis(crate::PACKAGE_MS)
    );
    assert_eq!(
        reply_budget(&json!({"op":"finalize","timeoutMs":7_200_000})),
        normal + Duration::from_secs(7200)
    );
    assert_eq!(
        reply_budget(&json!({"op":"finalize","timeoutMs":u64::MAX})),
        normal + Duration::from_millis(crate::lean::MAX_TIME)
    );
}
