//! A private per-generation local stream connects clients to one project owner.
//! Never retry a request once dispatch begins.
mod channel;
use channel::exchange;
pub(crate) mod catalog;
mod input;
#[cfg(windows)]
mod isolated;
#[cfg(windows)]
mod lifetime;
mod mcp;
mod server;
use crate::{Workspace, local::lockfile};
use anyhow::{Context, Result, bail, ensure};
pub use catalog::{UpdateGuard, live_projects, prepare_update, recent_projects, sessions};
pub(crate) use input::read_line;
pub use input::{RequestLine, request_lines};
pub use mcp::{mcp_stdio, mcp_workspaces};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub use server::serve;
use std::{
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub const MAX_REQUEST: usize = 32 * 1024 * 1024;
const MAX_REPLY: usize = 256 * 1024 * 1024;
const STARTUP: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_millis(10);
const CANCEL_SLOTS: usize = 4;
const MAX_CLIENTS: usize = 128;

// The service and a session-bound Windows launcher must agree about which
// clients need to finish before shutdown. Event subscriptions can reconnect.
enum Activity {
    Viewer,
    Subscription,
    Work,
}

fn activity(packet: &Value) -> Activity {
    match packet["request"]["op"].as_str() {
        Some("list" | "snapshot" | "events" | "read" | "search") if packet["observe"] == true => {
            Activity::Viewer
        }
        Some("events") => Activity::Subscription,
        _ => Activity::Work,
    }
}

// A long wait may occupy a thread on both sides of the connection. Leave
// room to cancel durable jobs at each admission point, even at saturation.
fn has_capacity(active: usize, normal: usize, request: &Value) -> bool {
    active < normal || (active < normal + CANCEL_SLOTS && request["op"] == "cancel")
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
    // Each project has to round-trip through JSON in service registrations and replies.
    ensure!(dir.to_str().is_some(), "Project path must be valid UTF-8");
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

#[cfg(unix)]
fn require_private(dir: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(dir)?;
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    ensure!(
        meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0,
        "Session directory must be private (0700)"
    );
    Ok(())
}

fn session_dir() -> Result<PathBuf> {
    let dir = match env::var_os("PROPOLIS_WORKSPACE_SESSION_DIR") {
        Some(path) => PathBuf::from(path),
        #[cfg(windows)]
        // Older clients created the profile directory with inherited permissions.
        // Keep their files untouched and put new registrations in a private child.
        None => profile_dir()?.join("private"),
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
    #[cfg(windows)]
    {
        fs::create_dir_all(dir.parent().context("Expected a session subdirectory")?)?;
        isolated::private(&dir, true).context(
            "Use an owner-only session directory or specify a new directory for Propolis to create",
        )?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&dir)?;
        require_private(&dir)?;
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
            && isolated::private(&dir, false).is_ok()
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

// v9 uses framed streams. Never send a request to a filesystem-only owner.
// Bump when a new client can send requests an older service cannot handle.
// API 10 adds bounded waits and continuation tickets to finalize.
// API 11 sizes workspace-scoped links before pagination.
const WORKSPACE_API: u8 = 11;

#[derive(Serialize, Deserialize)]
struct Endpoint {
    #[serde(default)]
    api: u8,
    project: PathBuf,
    // Unix markers are named by path. Bind them to the actual open lock
    // so an old service cannot receive edits for a replacement directory.
    #[cfg(unix)]
    #[serde(default)]
    lease: Option<(u64, u64)>,
    instance: Uuid,
    #[serde(default)]
    executable: Option<PathBuf>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    auto: bool,
}

pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &Path, limit: usize) -> Result<T> {
    ensure!(path.symlink_metadata()?.is_file(), "Invalid session file");
    Ok(serde_json::from_slice(&crate::read_bounded(
        path,
        limit as u64,
    )?)?)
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

fn locked(path: &Path) -> Result<bool> {
    if crate::local::file(path)?.is_none() {
        return Ok(false);
    }
    let file = match fs::File::open(path) {
        // A retiring owner can remove its generation between stat and open.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        other => other?,
    };
    match fs2::FileExt::try_lock_shared(&file) {
        Ok(()) => Ok(false),
        Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => Ok(true),
        Err(e) => Err(e.into()),
    }
}

impl Endpoint {
    // API 9 introduced framed control messages. The owner decides atomically
    // whether it is idle and releases its lease before acknowledging a drain.
    fn can_drain(&self) -> bool {
        self.auto && matches!(self.api, 9..=WORKSPACE_API)
    }

    fn require_current(&self) -> Result<()> {
        ensure!(
            self.api == WORKSPACE_API,
            "The running Propolis service uses a different workspace API. Stop it with the matching executable before upgrading."
        );
        Ok(())
    }

    #[cfg(unix)]
    fn lock_id(meta: fs::Metadata) -> (u64, u64) {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    }

    fn read(path: &Path) -> Result<Self> {
        read_json(path, 128 * 1024)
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
    let inbox = endpoint.inbox(dir);
    if !locked(&inbox.join("owner"))? {
        return Ok(None);
    }
    ensure!(
        endpoint.project == project || project_key(&endpoint.project) == project_key(project),
        "Mismatched service project"
    );
    #[cfg(unix)]
    {
        let lock = project.join(".propolis/service.lock");
        let matches = match endpoint.lease {
            Some(id) => crate::local::file(&lock)?.map(Endpoint::lock_id) == Some(id),
            None => locked(&lock)?,
        };
        ensure!(
            matches,
            "The running project moved. Restore its directory before reconnecting."
        );
    }
    Ok(Some((endpoint, inbox)))
}

fn discover(dir: &Path, project: &Path) -> Result<Option<PathBuf>> {
    let Some((endpoint, inbox)) = leased(dir, project)? else {
        return Ok(None);
    };
    endpoint.require_current()?;
    Ok(Some(inbox))
}

pub fn service_running(project: &Path) -> Result<bool> {
    let project = project_path(project)?;
    Ok(discover(&registry(&project, false)?, &project)?.is_some())
}

fn connect(project: &Path) -> Result<PathBuf> {
    discover(&registry(project, false)?, project)?.context("Project service unavailable")
}

fn lock_for(file: &fs::File, timeout: Duration) -> io::Result<()> {
    let until = Instant::now() + timeout;
    while let Err(error) = fs2::FileExt::try_lock_exclusive(file) {
        if error.raw_os_error() != fs2::lock_contended_error().raw_os_error() {
            return Err(error);
        }
        if Instant::now() >= until {
            return Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(RETRY);
    }
    Ok(())
}

fn autostart(project: &Path, executable: &Path, launched: impl FnOnce(&Path)) -> Result<PathBuf> {
    let dir = registry(project, false).context("Opening the private session registry")?;
    if let Some((owner, inbox)) = leased(&dir, project)?
        && owner.api == WORKSPACE_API
    {
        return Ok(inbox);
    }
    // Only a new owner must publish its executable in the JSON registration.
    // Check before start.lock would turn an empty directory into a project.
    let program = executable
        .to_str()
        .context("Executable path must be valid UTF-8")?;
    // Simultaneous clients must agree on the first server. The OS releases
    // this lock even when a client is killed during startup.
    let lock = lockfile(project, "start.lock")?;
    lock_for(&lock, STARTUP).context("Waiting for another client to start Propolis")?;
    let _starting = catalog::starting(executable)?;
    if let Some((owner, inbox)) = leased(&dir, project)? {
        if owner.api == WORKSPACE_API {
            return Ok(inbox);
        }
        if !owner.can_drain() {
            owner.require_current()?;
        }
        catalog::update_service(&inbox, "drain").context(
            "Cannot upgrade the running project service. Let active work finish and retry",
        )?;
    }
    // An older service may own the project without a compatible marker.
    // Check its lock only under the startup lock, never during publication.
    ensure!(
        !locked(&project.join(".propolis/service.lock"))?,
        "This workspace already has an owner. Use the same private session directory and Propolis version as that process."
    );
    let mut command = Command::new(program);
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

// Move large documents into the envelope without serializing a second copy.
fn packet(q: Value) -> Value {
    let mut packet = json!({});
    packet["request"] = q;
    packet
}

pub fn request_live(project: &Path, q: Value) -> Result<Value> {
    exchange(&connect(&project_path(project)?)?, packet(q), None, || {
        false
    })
}

pub use request_live as request;

pub(crate) fn observe(project: &Path, q: Value) -> Result<Value> {
    let wait = Duration::from_secs(if q["op"] == "list" { 1 } else { 5 });
    let mut packet = packet(q);
    packet["observe"] = true.into();
    exchange(&connect(project)?, packet, Some(wait), || false)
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
    remembered: AtomicBool,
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
            remembered: AtomicBool::new(false),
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
        self.call_observed(q, Default::default(), || false)
    }

    fn call_observed(
        &self,
        mut q: Value,
        route: crate::protocol::Route,
        cancelled: impl Fn() -> bool,
    ) -> Result<Value> {
        ensure!(!cancelled(), "Call cancelled before dispatch");
        // Opening by title overrides the default for this call only.
        let default_root = self
            .root
            .filter(|_| q.get("objective").is_none() && !crate::compat::opens_record(&q));
        let args = q
            .as_object_mut()
            .context("Expected a JSON request object")?;
        if let Some(agent) = &self.agent {
            args.entry("agent")
                .or_insert_with(|| Value::String(agent.clone()));
        }
        if let Some(root) = default_root {
            args.entry("root").or_insert_with(|| json!(root));
        }
        match &self.workspace {
            Some(workspace) => workspace.handle_observed(q, route, cancelled),
            None => {
                let inbox = match &self.launcher {
                    Some(executable) => autostart(&self.project, executable, |_inbox| {
                        #[cfg(windows)]
                        self.host.started(_inbox);
                    })?,
                    None => connect(&self.project)?,
                };
                let mut envelope = packet(q);
                if route.0.is_some() {
                    envelope["route"] = json!(route);
                }
                let reply = exchange(&inbox, envelope, None, cancelled)?;
                if let Some(exe) = &self.launcher
                    && !self.remembered.swap(true, Ordering::Relaxed)
                    && catalog::remember(exe, &self.project).is_err()
                {
                    // Other calls need not queue behind an advisory write.
                    // Let a later request retry after contention clears.
                    self.remembered.store(false, Ordering::Relaxed);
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
    fn a_suspended_history_writer_cannot_hold_a_committed_reply() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let first = lockfile(dir.path(), "recent.lock")?;
        let second = lockfile(dir.path(), "recent.lock")?;
        lock_for(&first, Duration::ZERO)?;
        assert_eq!(
            lock_for(&second, Duration::ZERO).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        drop(first);
        lock_for(&second, Duration::ZERO)?;
        Ok(())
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
