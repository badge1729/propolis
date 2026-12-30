//! One admission loop serializes update barriers and request admission.
use super::channel::{self, Frame, Listener, Stream};
use super::{
    Endpoint, MAX_REPLY, MAX_REQUEST, WORKSPACE_API, catalog, lockfile, marker, project_path,
    publish, registry,
};
use crate::Workspace;
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Write},
    path::Path,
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

fn answer(stream: &Stream, result: Result<Value>) -> Result<()> {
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
    channel::reply(stream, &bytes)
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

struct Incoming {
    stream: Stream,
    frame: Frame,
    since: Instant,
}

fn listen(
    mut listener: Listener,
    workspace: &Arc<Workspace>,
    active: &Arc<AtomicUsize>,
    auto: bool,
) -> Result<Option<Stream>> {
    let mut last = Instant::now();
    let requests = Arc::new(AtomicUsize::new(0));
    let mut pending = Vec::new();
    loop {
        while pending.len() < NORMAL_CLIENTS + 4 {
            let Some(stream) = listener.accept()? else {
                break;
            };
            pending.push(Incoming {
                stream,
                frame: Frame::default(),
                since: Instant::now(),
            });
        }
        let mut i = 0;
        while i < pending.len() {
            let item = &mut pending[i];
            let mut packet = match item.frame.receive(&item.stream, MAX_REQUEST) {
                Ok(Some(packet)) => packet,
                Ok(None) if item.since.elapsed() < super::STARTUP => {
                    i += 1;
                    continue;
                }
                _ => {
                    pending.swap_remove(i);
                    continue;
                }
            };
            let client = pending.swap_remove(i).stream;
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
            let client = Arc::new(client);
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
                            .handle_observed(q, || channel::closed(&target))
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
        let delay = if !pending.is_empty() || last.elapsed() < Duration::from_secs(1) {
            1
        } else {
            15
        };
        thread::sleep(Duration::from_millis(delay));
    }
}

fn discard(inbox: &Path) {
    if fs::symlink_metadata(inbox).is_ok_and(|m| m.is_dir()) {
        #[cfg(unix)]
        channel::cleanup(inbox);
        for name in ["clients", "owner"] {
            let _ = fs::remove_file(inbox.join(name));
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
    let listener = Listener::bind(&inbox)?;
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
        listen(listener, &workspace, &active, auto)
    })();
    let _ = fs::remove_file(&path);
    workspace.shutdown();
    let shutdown = Instant::now();
    while active.load(Ordering::Acquire) != 0 && shutdown.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(5));
    }
    drop(workspace);
    drop(owner);
    discard(&inbox);
    drop(registration);
    drop(lock);
    drop(image);
    if let Ok(Some(client)) = &result {
        let _ = answer(client, Ok(json!({"status":"stopped"})));
    }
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
    fn closing_a_subscriber_cancels_a_wait_without_a_return_directory() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let inbox = dir.path().join(Uuid::new_v4().to_string());
        fs::create_dir(&inbox)?;
        let mut listener = Listener::bind(&inbox)?;
        let peer = channel::test_connect(&inbox)?;
        let stream = listener.accept()?.unwrap();
        assert!(!channel::closed(&stream));
        let mut frame = Frame::default();
        let mut writer = &peer;
        writer.write_all(&[0, 0])?;
        assert!(frame.receive(&stream, 4)?.is_none());
        writer.write_all(&[0, 2, b'{'])?;
        assert!(frame.receive(&stream, 4)?.is_none());
        writer.write_all(b"}")?;
        assert_eq!(frame.receive(&stream, 4)?, Some(json!({})));
        writer.write_all(&u32::MAX.to_be_bytes())?;
        assert!(Frame::default().receive(&stream, 4).is_err());
        drop(peer);
        let until = Instant::now() + Duration::from_secs(2);
        while !channel::closed(&stream) {
            assert!(Instant::now() < until);
            thread::yield_now();
        }
        drop(listener);
        drop(stream);
        discard(&inbox);
        assert!(!inbox.exists());
        Ok(())
    }
}
