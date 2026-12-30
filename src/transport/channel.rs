//! One bounded, length-prefixed request per connection. Closing the stream
//! withdraws a wait. A failed connection is never replayed after sending.
use super::{MAX_REPLY, MAX_REQUEST, STARTUP};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    io::{self, Read, Write},
    path::Path,
    thread,
    time::{Duration, Instant},
};

// A nonblocking Windows pipe can report zero bytes written when a
// single write cannot fit in its quota. Frame size is independent of that quota.
const BUFFER: usize = 64 * 1024;

#[cfg(unix)]
mod local {
    use super::*;
    use std::{
        fs,
        os::unix::{
            fs::{DirBuilderExt, MetadataExt},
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
        if private(&dir).is_ok() {
            let _ = fs::remove_file(dir.join("s"));
            let _ = fs::remove_dir(dir);
        }
    }
    fn private(dir: &Path) -> Result<()> {
        let m = fs::symlink_metadata(dir)?;
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        ensure!(
            m.is_dir() && m.uid() == uid && m.mode() & 0o077 == 0,
            "Unsafe service directory"
        );
        Ok(())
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
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
                Err(e) => Err(e.into()),
            }
        }
    }
    pub fn connect(inbox: &Path, _: Instant) -> Result<Stream> {
        let dir = directory(inbox);
        private(&dir)?;
        let s = UnixStream::connect(dir.join("s"))?;
        s.set_nonblocking(true)?;
        Ok(s)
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
    }
    impl Listener {
        pub fn bind(inbox: &Path) -> Result<Self> {
            let name: Vec<_> = name(inbox).encode_utf16().chain([0]).collect();
            Ok(Self {
                next: pipe(&name, true)?,
                name,
            })
        }
        pub fn accept(&mut self) -> Result<Option<File>> {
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

fn send(mut stream: &Stream, bytes: &[u8], until: Instant) -> Result<()> {
    for mut rest in [&(bytes.len() as u32).to_be_bytes()[..], bytes] {
        while !rest.is_empty() {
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
    pub fn receive(&mut self, mut s: &Stream, limit: usize) -> Result<Option<Value>> {
        let mut buf = [0; BUFFER];
        loop {
            let needed = self.size.unwrap_or(4) - self.bytes.len();
            if needed == 0 {
                if self.size.is_some() {
                    return Ok(Some(serde_json::from_slice(&self.bytes)?));
                }
                let size = u32::from_be_bytes(self.bytes[..].try_into()?) as usize;
                ensure!(size > 0 && size <= limit, "Invalid service frame length");
                self.bytes.clear();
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
    send(stream, bytes, until)?;
    // Windows discards buffered pipe bytes when the last server handle closes.
    #[cfg(windows)]
    while !closed(stream) && Instant::now() < until {
        thread::sleep(Duration::from_millis(1))
    }
    Ok(())
}

pub(super) fn exchange(
    inbox: &Path,
    packet: Value,
    timeout: Option<Duration>,
    cancelled: impl Fn() -> bool,
) -> Result<Value> {
    #[cfg(windows)]
    let _lease = if packet["observe"] == true {
        None
    } else {
        super::lifetime::enter(inbox)?
    };
    let bytes = serde_json::to_vec(&packet)?;
    ensure!(
        bytes.len() <= MAX_REQUEST,
        "Message exceeds {MAX_REQUEST} bytes"
    );
    let start = Instant::now();
    let until = start + timeout.unwrap_or(STARTUP).min(STARTUP);
    let stream = local::connect(inbox, until)?;
    ensure!(
        super::locked(&inbox.join("owner"))?,
        "Service stopped before dispatch"
    );
    ensure!(!cancelled(), "Call cancelled before dispatch");
    send(&stream, &bytes, until)?;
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
            timeout.is_none_or(|t| start.elapsed() < t),
            "Timed out waiting for project service"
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
    if (packet["stop"] == true || packet["update"] == "drain")
        && response["answer"]["status"] == "stopped"
    {
        local::finish_stop(stream)?;
    } else {
        drop(stream);
    }
    if let Some(error) = response["error"].as_str() {
        bail!("{error}")
    }
    ensure!(response.get("answer").is_some(), "Invalid service response");
    Ok(response["answer"].take())
}

#[cfg(test)]
pub(super) fn test_connect(path: &Path) -> Result<Stream> {
    local::connect(path, Instant::now() + STARTUP)
}
