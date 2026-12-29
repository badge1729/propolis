//! A private filesystem channel connects isolated clients to one project owner.
//! Clients publish by rename. Only the process holding this generation's lease
//! may claim a call, and a claimed request is never automatically replayed.
pub(crate) mod catalog;
mod input;
#[cfg(windows)]
mod isolated;
#[cfg(windows)]
mod lifetime;
mod mcp;
mod notify;
mod server;
use crate::Workspace;
use anyhow::{Context, Result, bail, ensure};
pub use catalog::{UpdateGuard, live_projects, prepare_update, recent_projects, sessions};
pub use input::{RequestLine, request_lines};
pub use mcp::mcp_stdio;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub use server::serve;
use std::{
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub const MAX_REQUEST: usize = 32 * 1024 * 1024;
const MAX_REPLY: usize = 256 * 1024 * 1024;
const STARTUP: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_millis(10);

// A long wait may occupy a thread on both sides of the connection. Leave
// room to cancel durable jobs at each admission point, even at saturation.
fn has_capacity(active: usize, normal: usize, request: &Value) -> bool {
    active < normal || (active < normal + 4 && request["op"] == "cancel")
}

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

#[cfg(windows)]
fn profile_dir() -> Result<PathBuf> {
    Ok(
        PathBuf::from(env::var_os("LOCALAPPDATA").context("Missing LOCALAPPDATA")?)
            .join("Temp")
            .join("Propolis Workspace")
            .join("sessions-rust"),
    )
}

fn session_dir() -> Result<PathBuf> {
    let dir = match env::var_os("PROPOLIS_WORKSPACE_SESSION_DIR") {
        Some(path) => PathBuf::from(path),
        #[cfg(windows)]
        None => profile_dir()?,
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

fn registry(_project: &Path, _create: bool) -> Result<PathBuf> {
    #[cfg(windows)]
    if env::var_os("PROPOLIS_WORKSPACE_SESSION_DIR").is_none() {
        // Honor a still-running desktop service from before Windows clients
        // shared the project channel. Never create a second service.
        if !_create
            && let Ok(dir) = profile_dir()
            && path_marker(&dir, _project).is_file()
            && discover(&dir, _project)?.is_some()
        {
            return Ok(dir);
        }
        return isolated::registry(_project, _create);
    }
    session_dir()
}

#[cfg(windows)]
fn path_marker(dir: &Path, project: &Path) -> PathBuf {
    let key = crate::digest(project.as_os_str().as_encoded_bytes());
    dir.join(format!("{key}.propolis"))
}

pub(crate) fn project_key(project: &Path) -> String {
    #[cfg(windows)]
    if let Ok(id) = isolated::directory_id(project) {
        return crate::digest(id);
    }
    crate::digest(project.as_os_str().as_encoded_bytes())
}

fn marker(dir: &Path, project: &Path) -> PathBuf {
    dir.join(format!("{}.propolis", project_key(project)))
}

// A v7 owner appends shortcut links instead of replacing their group.
// A write must have identical semantics on both sides of the connection.
const WORKSPACE_API: u8 = 8;

#[derive(Serialize, Deserialize)]
struct Endpoint {
    #[serde(default)]
    api: u8,
    project: PathBuf,
    instance: Uuid,
    #[serde(default)]
    executable: Option<PathBuf>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    auto: bool,
}

fn read_json(path: &Path, limit: usize) -> Result<Value> {
    let info = fs::symlink_metadata(path)?;
    ensure!(
        info.is_file() && info.len() <= limit as u64,
        "Invalid message or size exceeds {limit} bytes"
    );
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

pub(crate) fn publish(path: &Path, bytes: &[u8]) -> Result<()> {
    // Use ordinary files and std's atomic rename. tempfile::persist calls
    // MoveFileExW with unprefixed paths, which fails in long Windows profiles.
    let dir = path.parent().context("Missing session directory")?;
    let mut file = tempfile::Builder::new().make_in(dir, |p| fs::File::create_new(p))?;
    file.write_all(bytes)?;
    fs::rename(file.into_temp_path(), path)
        .with_context(|| format!("Publishing {}", path.display()))?;
    Ok(())
}

fn locked(path: &Path) -> io::Result<bool> {
    let file = match fs::File::open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        other => other?,
    };
    match fs2::FileExt::try_lock_shared(&file) {
        Ok(()) => Ok(false),
        Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => Ok(true),
        Err(e) => Err(e),
    }
}

impl Endpoint {
    fn read(path: &Path) -> Result<Self> {
        Ok(serde_json::from_value(read_json(path, 128 * 1024)?)?)
    }

    fn inbox(&self, dir: &Path) -> PathBuf {
        dir.join(self.instance.to_string())
    }
}

/// The OS releases the lease even on a crash. A stale marker alone never
/// authorizes work, and a replacement owner always creates a fresh inbox.
fn leased(dir: &Path, project: &Path) -> Result<Option<(Endpoint, PathBuf)>> {
    let path = marker(dir, project);
    #[cfg(windows)]
    let path = if path.exists() {
        path
    } else {
        path_marker(dir, project)
    };
    let Ok(endpoint) = Endpoint::read(&path) else {
        return Ok(None);
    };
    ensure!(
        endpoint.project == project || project_key(&endpoint.project) == project_key(project),
        "Mismatched service project"
    );
    let inbox = endpoint.inbox(dir);
    Ok(locked(&inbox.join("owner"))?.then_some((endpoint, inbox)))
}

fn discover(dir: &Path, project: &Path) -> Result<Option<PathBuf>> {
    let Some((endpoint, inbox)) = leased(dir, project)? else {
        return Ok(None);
    };
    ensure!(
        endpoint.api == WORKSPACE_API,
        "The running Propolis service uses a different workspace API. Stop it with the matching executable before upgrading."
    );
    Ok(Some(inbox))
}

pub fn service_running(project: &Path) -> Result<bool> {
    let project = project_path(project)?;
    Ok(discover(&registry(&project, false)?, &project)?.is_some())
}

fn connect(project: &Path) -> Result<PathBuf> {
    discover(&registry(project, false)?, project)?.context("Project service unavailable")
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

fn autostart(project: &Path, executable: &Path, launched: impl FnOnce(&Path)) -> Result<PathBuf> {
    let dir = registry(project, false).context("Opening the private session registry")?;
    if let Some(inbox) = discover(&dir, project)? {
        return Ok(inbox);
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
    if let Some(inbox) = discover(&dir, project)? {
        return Ok(inbox);
    }
    // An older service may own the project without a compatible marker.
    // Check its lock only under the startup lock, never during publication.
    ensure!(
        !locked(&project.join(".propolis/service.lock"))?,
        "This workspace already has an owner. Use the same private session directory and Propolis version as that process."
    );
    // Do not let an update replace the image between spawn and publication.
    let _starting = catalog::starting(executable)?;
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
        if let Some(inbox) = discover(&dir, project)? {
            launched(&inbox);
            // A long-lived stdio client must reap its daemon on Unix.
            #[cfg(unix)]
            thread::spawn(move || {
                let _ = child.wait();
            });
            return Ok(inbox);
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

/// The caller owns a leased return address within this generation. The
/// claim and withdrawal race on the same rename source. On exit the last
/// caller can also remove an empty inbox left by an orderly shutdown.
struct Call(PathBuf);

impl Drop for Call {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.with_extension("pending"));
        server::reclaim(&self.0);
        let inbox = self.0.parent().unwrap();
        if !inbox.join("owner").exists() {
            let _ = fs::remove_dir(inbox);
        }
    }
}

fn exchange(
    inbox: &Path,
    packet: Value,
    timeout: Option<Duration>,
    cancelled: impl Fn() -> bool,
) -> Result<Value> {
    #[cfg(windows)]
    let _lease = if packet["observe"] == true {
        None
    } else {
        lifetime::enter(inbox)?
    };
    let bytes = serde_json::to_vec(&packet)?;
    ensure!(
        bytes.len() <= MAX_REQUEST,
        "Message exceeds {MAX_REQUEST} bytes"
    );
    let call = Call(
        tempfile::Builder::new()
            .prefix("call-")
            .rand_bytes(24)
            .tempdir_in(inbox)?
            .keep(),
    );
    // Reverse drop order releases the lease before the call reclaims its files.
    let waiter = fs::File::create_new(call.0.join("waiter"))?;
    fs2::FileExt::try_lock_exclusive(&waiter)?;
    let pending = call.0.with_extension("pending");
    let reply = call.0.join("response");
    let claimed = call.0.join("claimed");
    let owner = inbox.join("owner");
    let started = Instant::now();
    let mut probe = started;
    let mut wait = notify::watch(&call.0, 20);
    ensure!(!cancelled(), "Call cancelled before dispatch");
    publish(&pending, &bytes).context("Cannot publish to project service")?;
    loop {
        if reply.try_exists()? {
            break;
        }
        ensure!(!cancelled(), "Call cancelled");
        if let Some(limit) = timeout {
            ensure!(
                started.elapsed() < limit,
                "Timed out waiting for project service"
            );
        }
        if probe.elapsed() >= Duration::from_millis(250) {
            probe = Instant::now();
            // The server retains its claim until the response has been
            // published. A failed publish must not strand a client forever.
            let unclaimed = pending.try_exists()?;
            if !locked(&owner)? || (!unclaimed && !claimed.try_exists()?) {
                ensure!(
                    reply.try_exists()?,
                    "Project service disconnected or could not reply. Check the recorded state before retrying an edit"
                );
                break;
            }
            if unclaimed && started.elapsed() >= STARTUP && fs::remove_file(&pending).is_ok() {
                bail!("Project service did not accept the request within 30 seconds");
            }
        }
        wait(if started.elapsed() < Duration::from_millis(100) {
            Duration::from_millis(3)
        } else {
            Duration::from_millis(20)
        });
    }
    let mut response = read_json(&reply, MAX_REPLY)?;
    if let Some(error) = response["error"].as_str() {
        bail!("{error}");
    }
    ensure!(response.get("answer").is_some(), "Invalid service response");
    Ok(response["answer"].take())
}

pub fn request_live(project: &Path, q: Value) -> Result<Value> {
    exchange(
        &connect(&project_path(project)?)?,
        json!({"request":q}),
        None,
        || false,
    )
}

pub use request_live as request;

#[cfg(any(windows, test))]
pub(crate) fn observe(project: &Path, q: Value) -> Result<Value> {
    let wait = Duration::from_secs(if q["op"] == "list" { 1 } else { 5 });
    exchange(
        &connect(project)?,
        json!({"request":q,"observe":true}),
        Some(wait),
        || false,
    )
}

pub fn stop(project: &Path) -> Result<Value> {
    let project = project_path(project)?;
    if let Some(inbox) = discover(&registry(&project, false)?, &project)? {
        return exchange(&inbox, json!({"stop":true}), Some(STARTUP), || false);
    }
    ensure!(
        !locked(&project.join(".propolis/service.lock"))?,
        "A service holds the project lock. Use its private session directory and matching executable."
    );
    Ok(json!({"status":"stopped"}))
}

/// Shared client for MCP, JSON lines and one-shot CLI requests.
pub struct Client {
    opened: Option<fn(&Path, Uuid)>,
    remembered: std::sync::Once,
    project: PathBuf,
    workspace: Option<Workspace>,
    agent: Option<String>,
    root: Option<Uuid>,
    launcher: Option<PathBuf>,
    #[cfg(windows)]
    host: lifetime::Host,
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
            opened: None,
            remembered: std::sync::Once::new(),
            agent,
            root: None,
            launcher: None,
            #[cfg(windows)]
            host: lifetime::Host::default(),
        })
    }

    /// Supply the default investigation for this client. Request values win.
    /// This convenience for collaborators confers no access control.
    pub fn with_root(mut self, root: Option<Uuid>) -> Self {
        self.root = root;
        self
    }

    /// Notify the host when a persistent request resolves to an investigation.
    pub fn on_investigation(mut self, opened: fn(&Path, Uuid)) -> Self {
        self.opened = Some(opened);
        self
    }

    /// Allow persistent calls to start a service using this trusted Propolis
    /// executable when the project has no reachable service.
    pub fn with_autostart(mut self, executable: impl Into<PathBuf>) -> Self {
        self.launcher = Some(executable.into());
        self
    }

    pub fn call(&self, q: Value) -> Result<Value> {
        self.call_observed(q, || false)
    }

    fn call_observed(&self, mut q: Value, cancelled: impl Fn() -> bool) -> Result<Value> {
        let args = q
            .as_object_mut()
            .context("Expected a JSON request object")?;
        if let Some(agent) = &self.agent {
            args.entry("agent")
                .or_insert_with(|| Value::String(agent.clone()));
        }
        // An explicit objective selects an investigation for this call, just
        // as an explicit root does. Leave the session's default unchanged.
        if let Some(root) = self.root
            && !args.contains_key("objective")
        {
            args.entry("root").or_insert_with(|| json!(root));
        }
        match &self.workspace {
            Some(workspace) => workspace.handle_observed(q, cancelled),
            None => {
                let inbox = match &self.launcher {
                    Some(executable) => autostart(&self.project, executable, |_inbox| {
                        #[cfg(windows)]
                        self.host.started(_inbox);
                    })?,
                    None => connect(&self.project)?,
                };
                let reply = exchange(&inbox, json!({"request":q}), None, cancelled)?;
                if let Some(exe) = &self.launcher {
                    self.remembered.call_once(|| {
                        let _ = catalog::remember(exe, &self.project);
                    });
                }
                if let Some(opened) = self.opened
                    && let Some(root) = reply["root"].as_str().and_then(|id| id.parse().ok())
                {
                    opened(&self.project, root);
                }
                Ok(reply)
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
    fn saturation_leaves_only_bounded_cancellation_capacity() {
        let poll = json!({"op":"events"});
        let cancel = json!({"op":"cancel"});
        assert!(has_capacity(63, 64, &poll));
        assert!(!has_capacity(64, 64, &poll));
        assert!(has_capacity(64, 64, &cancel));
        assert!(!has_capacity(68, 64, &cancel));
    }

    #[test]
    fn publishing_supports_deep_session_directories() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("sessions/".repeat(32));
        fs::create_dir_all(&dir)?;
        let path = dir.join("registration.live");
        publish(&path, b"first")?;
        publish(&path, b"second")?;
        assert_eq!(fs::read(&path)?, b"second");
        assert_eq!(fs::read_dir(dir)?.count(), 1);
        Ok(())
    }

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
