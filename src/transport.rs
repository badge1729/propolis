//! One local service per project. Project files never contain the endpoint
//! capabilities. Each peer authenticates the other before sending any work.
//! We can retry discovery, but never automatically replay a submitted edit.
mod input;
mod mcp;
mod server;
use crate::Workspace;
use anyhow::{Context, Result, bail, ensure};
pub use input::{RequestLine, request_lines};
pub use mcp::mcp_stdio;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub use server::serve;
use std::{
    env, fs,
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub const MAX_REQUEST: usize = 32 * 1024 * 1024;
const MAX_REPLY: usize = 256 * 1024 * 1024;
const HANDSHAKE: Duration = Duration::from_secs(2);
const TRANSFER: Duration = Duration::from_secs(30);
const STARTUP: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_millis(25);

pub fn project_path(project: &Path) -> Result<PathBuf> {
    let dir = match fs::canonicalize(project) {
        Ok(dir) => dir,
        // A restricted Windows drive can allow directory reads while
        // denying GetFinalPathNameByHandle. Never fall back for a missing
        // path or a failed read. The project file lock still enforces one
        // writer when two clients supply distinct aliases of this path.
        #[cfg(windows)]
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => std::path::absolute(project)?,
        Err(e) => {
            return Err(e).with_context(|| format!("Cannot open project {}", project.display()));
        }
    };
    #[cfg(windows)]
    let dir = native_path(&dir);
    fs::read_dir(&dir)
        .with_context(|| format!("Cannot read project directory {}", dir.display()))?;
    Ok(dir)
}

/// Hand a regular absolute path to Lake, command interpreters and WebView2.
/// Preserve device paths and unusual components requiring verbatim semantics.
#[cfg(windows)]
fn native_path(path: &Path) -> PathBuf {
    use std::path::{Component, Prefix};
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return path.into();
    };
    let mut out = match prefix.kind() {
        Prefix::VerbatimDisk(drive) => PathBuf::from(format!("{}:\\", char::from(drive))),
        Prefix::VerbatimUNC(host, share) => {
            let mut root = std::ffi::OsString::from(r"\\");
            root.push(host);
            root.push(r"\");
            root.push(share);
            PathBuf::from(root)
        }
        _ => return path.into(),
    };
    for part in components {
        match part {
            Component::RootDir => {}
            Component::Normal(s) if !s.to_string_lossy().ends_with(['.', ' ']) => out.push(s),
            _ => return path.into(),
        }
    }
    out
}

fn session_dir() -> Result<PathBuf> {
    let dir = match env::var_os("PROPOLIS_WORKSPACE_SESSION_DIR") {
        Some(path) => PathBuf::from(path),
        #[cfg(windows)]
        // Ephemeral per-profile endpoints. Packaged Windows clients can
        // atomically rename files under the profile's Temp directory even
        // when the rest of LocalAppData is read-only.
        None => PathBuf::from(env::var_os("LOCALAPPDATA").context("Missing LOCALAPPDATA")?)
            .join("Temp")
            .join("Propolis Workspace")
            .join("sessions-rust"),
        #[cfg(unix)]
        None => {
            // SAFETY: geteuid has no preconditions.
            let uid = unsafe { libc::geteuid() };
            env::var_os("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(env::temp_dir)
                .join(format!("propolis-{uid}"))
        }
    };
    ensure!(
        dir.is_absolute(),
        "Use an absolute private session directory"
    );
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(&dir)?;
    let meta = fs::symlink_metadata(&dir)?;
    ensure!(meta.is_dir(), "Unsafe session directory");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        ensure!(
            meta.uid() == uid && meta.mode() & 0o077 == 0,
            "Session directory must be private (0700)"
        );
    }
    Ok(dir)
}

fn marker(dir: &Path, project: &Path) -> PathBuf {
    let key = crate::digest(project.as_os_str().as_encoded_bytes());
    dir.join(format!("{key}.propolis"))
}

#[derive(Serialize, Deserialize)]
struct Endpoint {
    project: PathBuf,
    port: u16,
    client: Uuid,
    server: Uuid,
}

impl Endpoint {
    fn read(path: &Path) -> Result<Self> {
        let info = fs::symlink_metadata(path)?;
        ensure!(
            info.is_file() && info.len() < 128 * 1024,
            "Invalid session file"
        );
        Ok(serde_json::from_reader(fs::File::open(path)?)?)
    }

    fn connect(&self, timeout: Duration) -> Result<TcpStream> {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        // On Windows a refused connection may take seconds after a crash.
        // The TCP listener is always local. Keep the longer timeout for
        // the service to schedule its handler and authenticate.
        let mut stream =
            TcpStream::connect_timeout(&addr, timeout.min(Duration::from_millis(250)))?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        stream.write_all(self.client.as_bytes())?;
        let mut proof = [0; 16];
        stream.read_exact(&mut proof)?;
        ensure!(
            proof == *self.server.as_bytes(),
            "Unexpected service identity"
        );
        stream.set_read_timeout(None)?;
        stream.set_write_timeout(Some(TRANSFER))?;
        Ok(stream)
    }

    // The handshake authenticates the running service. Finish its request
    // frame without waiting for access to the project database.
    fn ping(&self, timeout: Duration) -> Result<()> {
        let mut stream = self.connect(timeout)?;
        stream.set_write_timeout(Some(timeout))?;
        send(&mut stream, &json!({"ping":true}), MAX_REQUEST)
    }
}

/// Discover running projects for the desktop. Avoid starting any process.
pub fn live_projects() -> Result<Vec<PathBuf>> {
    let dir = session_dir()?;
    let mut projects = Vec::new();
    for entry in fs::read_dir(&dir)?.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "propolis") {
            continue;
        }
        if let Ok(endpoint) = Endpoint::read(&path)
            && path == marker(&dir, &endpoint.project)
            && endpoint.ping(Duration::from_millis(250)).is_ok()
        {
            projects.push(endpoint.project);
        }
    }
    projects.sort();
    Ok(projects)
}

fn endpoint_at(project: &Path, path: &Path) -> Result<Endpoint> {
    let endpoint = Endpoint::read(path)?;
    ensure!(endpoint.project == project, "Mismatched service project");
    Ok(endpoint)
}

/// Probe the local service without starting one or reading investigations.
pub fn service_running(project: &Path) -> Result<bool> {
    let project = project_path(project)?;
    let path = marker(&session_dir()?, &project);
    Ok(endpoint_at(&project, &path)
        .and_then(|endpoint| endpoint.ping(HANDSHAKE))
        .is_ok())
}

fn connect_at(project: &Path, path: &Path) -> Result<TcpStream> {
    endpoint_at(project, path)?.connect(HANDSHAKE)
}

fn connect(project: &Path) -> Result<TcpStream> {
    connect_at(project, &marker(&session_dir()?, project))
}

fn lockfile(project: &Path, name: &str) -> Result<fs::File> {
    let home = project.join(".propolis");
    fs::create_dir_all(&home)?;
    Ok(fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .read(true)
        .open(home.join(name))?)
}

fn autostart(project: &Path, executable: &Path) -> Result<TcpStream> {
    let path = marker(
        &session_dir().context("Opening the private session registry")?,
        project,
    );
    if let Ok(stream) = connect_at(project, &path) {
        return Ok(stream);
    }
    // Simultaneous clients must agree on the first server. The OS releases
    // this lock even when a client is killed during startup.
    let lock = lockfile(project, "start.lock")?;
    let waiting = Instant::now();
    loop {
        match fs2::FileExt::try_lock_exclusive(&lock) {
            Ok(()) => break,
            Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
                ensure!(
                    waiting.elapsed() < STARTUP,
                    "Timed out waiting for another client to start Propolis"
                );
                thread::sleep(RETRY);
            }
            Err(e) => return Err(e).context("Acquiring the project startup lock"),
        }
    }
    if let Ok(stream) = connect_at(project, &path) {
        return Ok(stream);
    }
    let mut command = Command::new(executable);
    command
        .arg("serve")
        .arg("--auto")
        .arg("--project")
        .arg(project)
        .stdin(Stdio::null())
        // Auto-serve writes only startup failure diagnostics to stdout.
        // Workers must not retain a stderr pipe to a short-lived CLI.
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn().context("Starting the project service")?;
    let start = Instant::now();
    loop {
        if let Ok(stream) = connect_at(project, &path) {
            // A long-lived stdio client must reap its daemon on Unix.
            #[cfg(unix)]
            thread::spawn(move || {
                let _ = child.wait();
            });
            return Ok(stream);
        }
        if let Some(status) = child.try_wait()? {
            let mut why = String::new();
            if let Some(stdout) = child.stdout {
                let _ = stdout.take(4096).read_to_string(&mut why);
            }
            bail!("Project service exited ({status}): {}", why.trim());
        }
        if start.elapsed() >= STARTUP {
            // Never leave a wedged launcher holding the project's writer lock.
            // Only this client's own unconfirmed child is eligible for cleanup.
            let _ = child.kill();
            let _ = child.wait();
            bail!(
                "Timed out starting Propolis. Try 'propolis serve --project DIR' in a persistent terminal."
            );
        }
        thread::sleep(RETRY);
    }
}

fn send(stream: &mut TcpStream, value: &Value, limit: usize) -> Result<()> {
    let payload = serde_json::to_vec(value)?;
    ensure!(payload.len() <= limit, "Message exceeds {limit} bytes");
    write_frame(stream, &payload)
}

fn write_frame(stream: &mut TcpStream, payload: &[u8]) -> Result<()> {
    stream.write_all(&(payload.len() as u32).to_be_bytes())?;
    stream.write_all(payload)?;
    Ok(())
}

fn receive(stream: &mut TcpStream, limit: usize) -> Result<Value> {
    let mut header = [0; 4];
    stream.read_exact(&mut header)?;
    let size = u32::from_be_bytes(header) as usize;
    ensure!(size <= limit, "Message exceeds {limit} bytes");
    // A job may take hours before any reply is ready. Once its size is
    // known, a stalled transfer should not keep the client alive forever.
    stream.set_read_timeout(Some(TRANSFER))?;
    let mut payload = vec![0; size];
    stream.read_exact(&mut payload)?;
    Ok(serde_json::from_slice(&payload)?)
}

fn exchange(mut stream: TcpStream, packet: Value) -> Result<Value> {
    send(&mut stream, &packet, MAX_REQUEST)?;
    let mut reply = receive(&mut stream, MAX_REPLY)
        .context("Service disconnected. Check the recorded state before retrying an edit")?;
    if let Some(error) = reply["error"].as_str() {
        bail!("{error}");
    }
    ensure!(reply.get("answer").is_some(), "Invalid service response");
    Ok(reply["answer"].take())
}

fn request_packet(q: Value) -> Value {
    let mut packet = json!({});
    packet["request"] = q;
    packet
}

/// Send one request to an already running service. For automatic startup,
/// use [Client::with_autostart] with a trusted Propolis executable.
pub fn request_live(project: &Path, q: Value) -> Result<Value> {
    let project = project_path(project)?;
    exchange(
        connect(&project).context("Project service unavailable")?,
        request_packet(q),
    )
}

pub use request_live as request;

/// Read from an already discovered endpoint using its original path spelling.
/// Bound the wait for a response header so a stalled service cannot leave
/// the viewer waiting forever. Normal agent requests may wait for hours.
#[cfg(any(windows, test))]
pub(crate) fn observe(project: &Path, q: Value) -> Result<Value> {
    let stream = connect(project)?;
    let wait = if q["op"] == "list" {
        Duration::from_secs(1)
    } else {
        Duration::from_secs(5)
    };
    stream.set_read_timeout(Some(wait))?;
    exchange(stream, request_packet(q))
}

pub fn stop(project: &Path) -> Result<Value> {
    let project = project_path(project)?;
    match connect(&project) {
        Ok(stream) => exchange(stream, json!({"stop":true})),
        Err(_) => {
            if project.join(".propolis/service.lock").exists() {
                let lock = lockfile(&project, "service.lock")?;
                fs2::FileExt::try_lock_exclusive(&lock)
                    .context("A service holds the project lock but cannot be reached")?;
            }
            Ok(json!({"status":"stopped"}))
        }
    }
}

/// Shared client for MCP, JSON lines and one-shot CLI requests.
pub struct Client {
    project: PathBuf,
    workspace: Option<Workspace>,
    agent: Option<String>,
    root: Option<Uuid>,
    launcher: Option<PathBuf>,
}

impl Client {
    /// Create an in-memory workspace or connect to an existing service.
    /// Persistent library clients never launch their host application.
    pub fn new(project: &Path, memory: bool, agent: Option<String>) -> Result<Self> {
        let project = project_path(project)?;
        let workspace = if memory {
            Some(Workspace::open(&project, true)?)
        } else {
            None
        };
        Ok(Self {
            project,
            workspace,
            agent,
            root: None,
            launcher: None,
        })
    }

    /// Supply the default investigation for this client. Request values win.
    /// This convenience for collaborators confers no access control.
    pub fn with_root(mut self, root: Option<Uuid>) -> Self {
        self.root = root;
        self
    }

    /// Allow persistent calls to start a service using this trusted Propolis
    /// executable when the project has no reachable service.
    pub fn with_autostart(mut self, executable: impl Into<PathBuf>) -> Self {
        self.launcher = Some(executable.into());
        self
    }

    pub fn call(&self, q: Value) -> Result<Value> {
        self.call_observed(q, |_| Ok(()))
    }

    fn call_observed(
        &self,
        mut q: Value,
        connected: impl FnOnce(&TcpStream) -> Result<()>,
    ) -> Result<Value> {
        let args = q
            .as_object_mut()
            .context("Expected a JSON request object")?;
        if let Some(agent) = &self.agent {
            args.entry("agent")
                .or_insert_with(|| Value::String(agent.clone()));
        }
        if let Some(root) = self.root {
            args.entry("root").or_insert_with(|| json!(root));
        }
        match &self.workspace {
            Some(workspace) => workspace.handle(q),
            None => {
                let stream = match &self.launcher {
                    Some(executable) => autostart(&self.project, executable)?,
                    None => connect(&self.project).context("Project service unavailable")?,
                };
                connected(&stream)?;
                exchange(stream, request_packet(q))
            }
        }
    }

    pub fn shutdown(&self) {
        if let Some(workspace) = &self.workspace {
            workspace.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_clients_only_start_an_explicit_service_executable() -> Result<()> {
        let project = tempfile::tempdir()?;
        let client = Client::new(project.path(), false, None)?;
        assert!(client.launcher.is_none());
        let executable = project.path().join("propolis");
        let client = client.with_autostart(&executable);
        assert_eq!(client.launcher.as_ref(), Some(&executable));
        assert!(!project.path().join(".propolis").exists());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn ordinary_verbatim_paths_are_usable_by_command_interpreters() {
        for (input, expected) in [
            (r"\\?\D:\Research\α β", r"D:\Research\α β"),
            (r"\\?\UNC\server\share\math", r"\\server\share\math"),
            (r"\\?\D:\Research\space ", r"\\?\D:\Research\space "),
            (r"D:\Research", r"D:\Research"),
        ] {
            assert_eq!(native_path(Path::new(input)), Path::new(expected));
        }
    }
}
