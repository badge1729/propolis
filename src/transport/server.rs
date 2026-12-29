//! Only accept work from this owner's inbox inside the private registry.
//! Each service generation has its own inbox and an OS-backed lease.
use super::{
    Endpoint, MAX_REPLY, MAX_REQUEST, WORKSPACE_API, catalog, locked, lockfile, marker,
    project_path, publish, read_json, registry,
};
use crate::Workspace;
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const IDLE: Duration = Duration::from_secs(30 * 60);
const NORMAL_CLIENTS: usize = 124;

fn answer(path: &Path, result: Result<Value>) -> Result<()> {
    let mut payload = json!({});
    match result {
        Ok(value) => payload["answer"] = value,
        Err(e) => payload["error"] = json!(format!("{e:#}")),
    }
    let mut bytes = serde_json::to_vec(&payload)?;
    if bytes.len() > MAX_REPLY {
        bytes = serde_json::to_vec(&json!({"error":format!(
            "Reply exceeds {MAX_REPLY} bytes. Read a smaller page and check history before retrying an edit."
        )}))?;
    }
    let sent = publish(&path.join("response"), &bytes);
    let _ = fs::remove_file(path.join("claimed"));
    reclaim(path);
    sent
}

struct Active(Arc<AtomicUsize>);
impl Active {
    fn enter(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::Relaxed);
        Self(count.clone())
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

// A viewer can always fall back to a committed snapshot. Its reads never
// restart the idle clock. An agent subscription does refresh that clock
// but, like the viewer, can be woken when an update needs to drain.
fn activity(packet: &Value, requests: &Arc<AtomicUsize>, last: &mut Instant) -> Option<Active> {
    let op = packet["request"]["op"].as_str().unwrap_or_default();
    if packet["observe"] == true && matches!(op, "list" | "snapshot" | "events" | "read" | "search")
    {
        return None;
    }
    *last = Instant::now();
    (op != "events").then(|| Active::enter(requests))
}

fn call_name(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .and_then(|s| s.strip_prefix("call-"))
        .is_some_and(|id| id.len() == 24 && id.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn abandoned(path: &Path) -> bool {
    matches!(locked(&path.join("waiter")), Ok(false))
}

fn stale(entry: &fs::DirEntry) -> bool {
    call_name(&entry.file_name())
        && entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age >= super::STARTUP)
}

// Never remove a response that its caller can still collect. Only touch
// the fixed protocol files in this generation's own return directories.
pub(super) fn reclaim(path: &Path) {
    if fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) && abandoned(path) {
        for name in ["response", "claimed", "waiter"] {
            let _ = fs::remove_file(path.join(name));
        }
        let _ = fs::remove_dir(path);
    }
}

fn accept(entry: &fs::DirEntry) -> Option<(PathBuf, Value)> {
    let pending = entry.path();
    if pending.extension()? != "pending" || !call_name(pending.file_stem()?) {
        return None;
    }
    let client = pending.with_extension("");
    if !fs::symlink_metadata(&client).is_ok_and(|m| m.is_dir()) || abandoned(&client) {
        let _ = fs::remove_file(pending);
        reclaim(&client);
        return None;
    }
    let claim = client.join("claimed");
    if fs::rename(pending, &claim).is_err() {
        // A cancelling caller can withdraw its pending request.
        return None;
    }
    match read_json(&claim, MAX_REQUEST) {
        Ok(packet) => Some((client, packet)),
        Err(e) => {
            let _ = answer(&client, Err(e));
            None
        }
    }
}

fn listen(
    inbox: &Path,
    workspace: &Arc<Workspace>,
    active: &Arc<AtomicUsize>,
    auto: bool,
) -> Result<Option<PathBuf>> {
    let mut last = Instant::now();
    let mut sweep = last;
    let mut wait = super::notify::watch(inbox, 150);
    let requests = Arc::new(AtomicUsize::new(0));
    loop {
        let clean = sweep.elapsed() >= Duration::from_secs(60);
        if clean {
            sweep = Instant::now();
        }
        for entry in fs::read_dir(inbox)? {
            let entry = entry?;
            if clean && stale(&entry) {
                reclaim(&entry.path());
            }
            let Some((client, mut packet)) = accept(&entry) else {
                continue;
            };
            if packet["stop"] == true {
                return Ok(Some(client));
            }
            if let Some(action) = packet["update"].as_str() {
                if !auto || requests.load(Ordering::Acquire) != 0 || workspace.busy() {
                    let _ = answer(
                        &client,
                        Err(anyhow::anyhow!(
                            "Work is active. Let pending requests and jobs finish, then retry the update"
                        )),
                    );
                } else if action == "drain" {
                    return Ok(Some(client));
                } else {
                    let _ = answer(&client, Ok(json!({"status":"idle"})));
                }
                continue;
            }
            if !super::has_capacity(
                active.load(Ordering::Acquire),
                NORMAL_CLIENTS,
                &packet["request"],
            ) {
                let _ = answer(
                    &client,
                    Err(anyhow::anyhow!("Too many concurrent requests")),
                );
                continue;
            }
            let guard = Active::enter(active);
            let request = activity(&packet, &requests, &mut last);
            let target = client.clone();
            let workspace = Arc::downgrade(workspace);
            let worker = thread::Builder::new()
                .name("propolis-client".into())
                .spawn(move || {
                    let _guards = (guard, request);
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let q = packet.get_mut("request").context("Invalid request")?.take();
                        workspace
                            .upgrade()
                            .context("Service stopping")?
                            .handle_observed(q, || abandoned(&target))
                    }))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("Workspace call failed")));
                    let _ = answer(&target, result);
                });
            if let Err(e) = worker {
                let _ = answer(&client, Err(e.into()));
            }
        }
        if auto
            && last.elapsed() >= IDLE
            && requests.load(Ordering::Acquire) == 0
            && !workspace.busy()
        {
            return Ok(None);
        }
        let delay = match last.elapsed().as_secs() {
            0 => 3,
            1..60 => 30,
            _ => 150,
        };
        wait(Duration::from_millis(delay));
    }
}

// Remove only the inbox for this generation. Callers own their replies and
// can still collect them after stop. Unclaimed calls are never recovered.
fn discard(inbox: &Path) {
    if fs::symlink_metadata(inbox).is_ok_and(|m| m.is_dir())
        && let Ok(files) = fs::read_dir(inbox)
    {
        for file in files.flatten() {
            let path = file.path();
            if call_name(&file.file_name()) {
                reclaim(&path);
            } else if file.file_name() == "owner"
                || file.file_name() == "clients"
                || (path.extension().is_some_and(|x| x == "pending")
                    && path.file_stem().is_some_and(call_name))
            {
                let _ = fs::remove_file(path);
            }
        }
        let _ = fs::remove_dir(inbox);
    }
}

pub fn serve(project: &Path, auto: bool) -> Result<()> {
    let exe = std::env::current_exe()?;
    let gate = catalog::starting(&exe)?;
    let project = project_path(project)?;
    let lock = lockfile(&project, "service.lock")?;
    fs2::FileExt::try_lock_exclusive(&lock)
        .context("A Propolis service is already running for this project")?;
    let dir = registry(&project, true)?;
    let path = marker(&dir, &project);
    if let Ok(old) = Endpoint::read(&path)
        && super::project_key(&old.project) == super::project_key(&project)
        && !super::locked(&old.inbox(&dir).join("owner"))?
    {
        discard(&old.inbox(&dir));
    }
    let endpoint = Endpoint {
        api: WORKSPACE_API,
        project,
        instance: Uuid::new_v4(),
        executable: Some(exe.clone()),
        version: Some(env!("CARGO_PKG_VERSION").into()),
        auto,
    };
    let workspace = Arc::new(Workspace::open(&endpoint.project, false)?);
    let registration = catalog::register(&exe, &endpoint.project)?;
    let inbox = endpoint.inbox(&dir);
    fs::create_dir(&inbox)?;
    let owner = fs::File::create_new(inbox.join("owner"))?;
    fs2::FileExt::try_lock_exclusive(&owner)?;
    #[cfg(windows)]
    if auto && super::lifetime::session_bound() {
        fs::File::create_new(inbox.join("clients"))?;
    }
    publish(&path, &serde_json::to_vec(&endpoint)?)?;
    // Reopen local startup admission, retaining the installation lease until
    // this service has released its project. Never publish a drain reply first.
    let image = gate.published();
    if !auto {
        let _ = catalog::remember(&exe, &endpoint.project);
    }
    let active = Arc::new(AtomicUsize::new(0));
    let result = (|| {
        if !auto {
            let mut out = io::stdout().lock();
            writeln!(
                out,
                "{}",
                json!({"status":"listening","project":endpoint.project})
            )?;
            out.flush()?;
        }
        listen(&inbox, &workspace, &active, auto)
    })();
    let _ = fs::remove_file(&path);
    workspace.shutdown();
    let shutdown = Instant::now();
    while active.load(Ordering::Acquire) != 0 && shutdown.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(5));
    }
    drop(workspace);
    drop(registration);
    drop(lock);
    drop(image);
    if let Ok(Some(client)) = &result {
        let _ = answer(client, Ok(json!({"status":"stopped"})));
    }
    drop(owner);
    discard(&inbox);
    result.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observing_never_keeps_a_service_open_or_exempts_an_edit() {
        let requests = Arc::new(AtomicUsize::new(0));
        let expired = Instant::now() - Duration::from_secs(1);
        let mut last = expired;
        for op in ["snapshot", "events", "read", "search"] {
            let packet = json!({"observe":true,"request":{"op":op}});
            assert!(activity(&packet, &requests, &mut last).is_none());
            assert_eq!(last, expired);
        }
        let edit = json!({"observe":true,"request":{"op":"write"}});
        let work = activity(&edit, &requests, &mut last);
        assert_eq!(requests.load(Ordering::Acquire), 1);
        assert!(last > expired);
        drop(work);
        assert_eq!(requests.load(Ordering::Acquire), 0);
    }

    #[test]
    fn discarding_a_generation_preserves_only_claimable_replies() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let inbox = dir.path().join("inbox");
        fs::create_dir(&inbox)?;
        let active = inbox.join(format!("call-{}", "a".repeat(24)));
        let orphan = inbox.join(format!("call-{}", "b".repeat(24)));
        for path in [&active, &orphan] {
            fs::create_dir(path)?;
            fs::write(path.join("waiter"), "")?;
            fs::write(path.join("response"), "saved")?;
        }
        let waiter = fs::File::open(active.join("waiter"))?;
        fs2::FileExt::try_lock_exclusive(&waiter)?;
        discard(&inbox);
        assert!(!orphan.exists());
        assert_eq!(fs::read_to_string(active.join("response"))?, "saved");
        drop(waiter);
        discard(&inbox);
        assert!(!inbox.exists());
        Ok(())
    }
}
