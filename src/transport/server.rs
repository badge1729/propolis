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
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const IDLE: Duration = Duration::from_secs(30 * 60);
const NORMAL_CLIENTS: usize = super::MAX_CLIENTS - super::CANCEL_SLOTS;

// Count across pending frames and active calls, including concurrent in-process
// services. Small control messages still pass when large transfers saturate.
static REQUEST_BYTES: AtomicUsize = AtomicUsize::new(0);
static REPLY_BYTES: AtomicUsize = AtomicUsize::new(0);

struct Reservation(&'static AtomicUsize, usize);

impl Reservation {
    fn admit(&mut self, bytes: usize, limit: usize) -> bool {
        if bytes <= 4096 || bytes <= self.1 {
            return true;
        }
        let delta = bytes - self.1;
        if self
            .0
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                (used + delta <= limit).then_some(used + delta)
            })
            .is_err()
        {
            return false;
        }
        self.1 = bytes;
        true
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.0.fetch_sub(self.1, Ordering::Relaxed);
    }
}

struct Reply {
    bytes: Vec<u8>,
    reserved: Reservation,
}

impl Write for Reply {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        let size = self.bytes.len().saturating_add(input.len());
        if size > MAX_REPLY || !self.reserved.admit(size.next_power_of_two(), 2 * MAX_REPLY) {
            return Err(io::Error::other("Reply budget exhausted"));
        }
        // A large string followed by a single delimiter can otherwise double
        // Vec's capacity beyond the bytes charged to this reply.
        if self.reserved.1 > self.bytes.capacity() {
            self.bytes
                .try_reserve_exact(self.reserved.1 - self.bytes.len())
                .map_err(io::Error::other)?;
        }
        self.bytes.extend_from_slice(input);
        Ok(input.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn answer(stream: &Stream, result: Result<Value>) -> Result<()> {
    let mut payload = json!({});
    match result {
        Ok(value) => payload["answer"] = value,
        Err(e) => payload = serde_json::to_value(crate::Failure::from(e))?,
    }
    let mut reply = Reply {
        bytes: Vec::new(),
        reserved: Reservation(&REPLY_BYTES, 0),
    };
    if serde_json::to_writer(&mut reply, &payload).is_err() {
        drop(reply);
        return channel::reply(stream, br#"{"error":"Reply budget exceeded. Read a smaller page and check history before retrying an edit."}"#);
    }
    drop(payload);
    channel::reply(stream, &reply.bytes)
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
fn track(packet: &Value, requests: &Arc<AtomicUsize>, last: &mut Instant) -> Option<Active> {
    let activity = super::activity(packet);
    if matches!(activity, super::Activity::Viewer) {
        return None;
    }
    *last = Instant::now();
    matches!(activity, super::Activity::Work).then(|| Active::enter(requests))
}

struct Incoming {
    stream: Stream,
    frame: Frame,
    reserved: Reservation,
    since: Instant,
}

struct Service {
    workspace: Workspace,
    cancel: AtomicBool,
}

impl Service {
    fn retire(self: Arc<Self>, active: &AtomicUsize, grace: Duration) {
        self.workspace.shutdown();
        let start = Instant::now();
        while active.load(Ordering::Acquire) != 0 && start.elapsed() < grace {
            thread::sleep(Duration::from_millis(5));
        }
        // Slow readers can outlive the reply grace. Workspace users cannot
        // outlive the project and installation leases. Admission has ended,
        // so only existing handlers can still hold a service reference.
        self.cancel.store(true, Ordering::Release);
        while Arc::strong_count(&self) != 1 {
            thread::sleep(Duration::from_millis(5));
        }
    }
}

fn listen(
    mut listener: Listener,
    service: &Arc<Service>,
    active: &Arc<AtomicUsize>,
    auto: bool,
) -> Result<Option<Stream>> {
    let mut last = Instant::now();
    let requests = Arc::new(AtomicUsize::new(0));
    let mut pending = Vec::new();
    // A partially received frame can still turn out to be a write.
    let idle = |pending: &[Incoming]| {
        pending.is_empty() && requests.load(Ordering::Acquire) == 0 && !service.workspace.busy()
    };
    loop {
        while pending.len() < super::MAX_CLIENTS {
            let Some(stream) = listener.accept()? else {
                break;
            };
            pending.push(Incoming {
                stream,
                frame: Frame::default(),
                reserved: Reservation(&REQUEST_BYTES, 0),
                since: Instant::now(),
            });
        }
        let mut i = 0;
        while i < pending.len() {
            let item = &mut pending[i];
            let mut packet = match item.frame.receive_when(&item.stream, MAX_REQUEST, |size| {
                item.reserved.admit(size, 4 * MAX_REQUEST)
            }) {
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
            let Incoming {
                stream: client,
                reserved,
                ..
            } = pending.swap_remove(i);
            if packet["stop"] == true {
                return Ok(Some(client));
            }
            if let Some(action) = packet["update"].as_str() {
                if !auto || !idle(&pending) {
                    let _ = listener.respond(Arc::new(client), json!({
                        "error":"Work is active. Let pending requests and jobs finish, then retry the update"
                    }));
                } else if action == "drain" {
                    return Ok(Some(client));
                } else {
                    let _ = listener.respond(Arc::new(client), json!({"answer":{"status":"idle"}}));
                }
                continue;
            }
            if !super::has_capacity(
                active.load(Ordering::Acquire),
                NORMAL_CLIENTS,
                &packet["request"],
            ) {
                let _ = listener.respond(
                    Arc::new(client),
                    json!({"error":"Too many concurrent requests"}),
                );
                continue;
            }
            let guard = Active::enter(active);
            let request = track(&packet, &requests, &mut last);
            let client = Arc::new(client);
            let target = client.clone();
            let service = service.clone();
            let worker = thread::Builder::new()
                .name("propolis-client".into())
                .spawn(move || {
                    let _guards = (guard, request, reserved);
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let q = packet.get_mut("request").context("Invalid request")?.take();
                        let route = serde_json::from_value(packet["route"].take())?;
                        service.workspace.handle_observed(q, route, || {
                            service.cancel.load(Ordering::Acquire) || channel::closed(&target)
                        })
                    }))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("Workspace call failed")));
                    drop(service);
                    let _ = answer(&target, result);
                });
            if let Err(e) = worker {
                let _ = listener.respond(client, json!({"error":e.to_string()}));
            }
        }
        if auto && last.elapsed() >= IDLE && idle(&pending) {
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

// Release the generation even if binding or publishing the endpoint fails.
struct Inbox<'a>(&'a Path);
impl Drop for Inbox<'_> {
    fn drop(&mut self) {
        discard(self.0);
    }
}

pub fn serve(project: &Path, auto: bool) -> Result<()> {
    let exe = std::env::current_exe()?;
    exe.to_str()
        .context("Executable path must be valid UTF-8")?;
    let gate = catalog::starting(&exe)?;
    let project = project_path(project)?;
    let lock = lockfile(&project, "service.lock")?;
    fs2::FileExt::try_lock_exclusive(&lock)
        .context("A Propolis service is already running for this project")?;
    let endpoint = Endpoint {
        api: WORKSPACE_API,
        project,
        #[cfg(unix)]
        lease: Some(Endpoint::lock_id(lock.metadata()?)),
        instance: Uuid::new_v4(),
        executable: Some(exe.clone()),
        version: Some(env!("CARGO_PKG_VERSION").into()),
        auto,
    };
    let descriptor = serde_json::to_vec(&endpoint)?;
    let project = &endpoint.project;
    let dir = registry(project, true)?;
    let path = marker(&dir, project);
    if let Ok(old) = Endpoint::read(&path) {
        let inbox = old.inbox(&dir);
        anyhow::ensure!(
            !super::locked(&inbox.join("owner"))?,
            "A running service still owns this project path"
        );
        if super::project_key(&old.project) == super::project_key(project) {
            discard(&inbox);
        }
    }
    let service = Arc::new(Service {
        workspace: Workspace::open(project, false)?,
        cancel: AtomicBool::new(false),
    });
    let registration = catalog::register(&exe, project)?;
    let inbox = endpoint.inbox(&dir);
    fs::create_dir(&inbox)?;
    let cleanup = Inbox(&inbox);
    let owner = fs::File::create_new(inbox.join("owner"))?;
    fs2::FileExt::try_lock_exclusive(&owner)?;
    #[cfg(windows)]
    if auto && super::lifetime::session_bound() {
        fs::File::create_new(inbox.join("clients"))?;
    }
    let listener = Listener::bind(&inbox)?;
    publish(&path, &descriptor)?;
    // Reopen local startup admission, retaining the installation lease until
    // this service has released its project. Never publish a drain reply first.
    let image = gate.published();
    if !auto {
        let _ = catalog::remember(&exe, project);
    }
    let active = Arc::new(AtomicUsize::new(0));
    let result = (|| {
        if !auto {
            let mut out = io::stdout().lock();
            writeln!(out, "{}", json!({"status":"listening","project":project}))?;
            out.flush()?;
        }
        listen(listener, &service, &active, auto)
    })();
    let _ = fs::remove_file(&path);
    service.retire(&active, Duration::from_secs(5));
    drop(owner);
    drop(cleanup);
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
    fn retirement_waits_for_workspace_users_but_not_stalled_readers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let service = Arc::new(Service {
            workspace: Workspace::open(dir.path(), false)?,
            cancel: AtomicBool::new(false),
        });
        let handler = service.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let retiring = thread::spawn(move || {
            service.retire(&AtomicUsize::new(1), Duration::ZERO);
            tx.send(()).unwrap();
        });
        let until = Instant::now() + Duration::from_secs(5);
        while !handler.cancel.load(Ordering::Acquire) {
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(1));
        }
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
        drop(handler);
        rx.recv_timeout(Duration::from_secs(5))?;
        retiring.join().unwrap();
        drop(Workspace::open(dir.path(), false)?);
        Ok(())
    }

    #[test]
    fn drain_refuses_a_partially_received_edit_and_the_edit_completes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let inbox = dir.path().join(Uuid::new_v4().to_string());
        fs::create_dir(&inbox)?;
        let cleanup = Inbox(&inbox);
        let owner = fs::File::create_new(inbox.join("owner"))?;
        fs2::FileExt::try_lock_exclusive(&owner)?;
        let listener = Listener::bind(&inbox)?;
        let service = Arc::new(Service {
            workspace: Workspace::open(dir.path(), true)?,
            cancel: AtomicBool::new(false),
        });
        let mut editor = channel::test_connect(&inbox)?;
        let edit = br#"{"request":{"op":"open","objective":"Across a drain"}}"#;
        editor.write_all(&(edit.len() as u32).to_be_bytes())?;
        editor.write_all(&edit[..1])?;
        let server = thread::spawn(move || -> Result<()> {
            let active = Arc::new(AtomicUsize::new(0));
            let client = listen(listener, &service, &active, true)?.unwrap();
            service.retire(&active, Duration::from_secs(5));
            answer(&client, Ok(json!({"status":"stopped"})))
        });
        let control =
            |packet| channel::exchange(&inbox, packet, Some(Duration::from_secs(5)), || false);
        let denied = control(json!({"update":"drain"})).unwrap_err();
        assert!(denied.to_string().contains("Work is active"), "{denied:#}");
        editor.write_all(&edit[1..])?;
        let until = Instant::now() + Duration::from_secs(5);
        let mut frame = Frame::default();
        let reply = loop {
            if let Some(reply) = frame.receive(&editor, MAX_REPLY)? {
                break reply;
            }
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(1));
        };
        drop(editor);
        control(json!({"stop":true}))?;
        server.join().unwrap()?;
        assert!(reply["answer"]["root"].is_string(), "{reply}");
        drop(owner);
        drop(cleanup);
        Ok(())
    }

    #[test]
    fn large_transfers_share_capacity_without_blocking_control_messages() {
        static USED: AtomicUsize = AtomicUsize::new(0);
        let mut first = Reservation(&USED, 0);
        let mut second = Reservation(&USED, 0);
        assert!(first.admit(8192, 16384));
        assert!(first.admit(16384, 16384));
        assert!(!second.admit(8192, 16384));
        assert!(second.admit(1024, 16384));
        drop(first);
        assert!(second.admit(16384, 16384));
        drop(second);
        assert_eq!(USED.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn serialization_stops_before_copying_a_chunk_that_would_exceed_capacity() {
        static USED: AtomicUsize = AtomicUsize::new(0);
        let mut other = Reservation(&USED, 0);
        assert!(other.admit(2 * MAX_REPLY, 2 * MAX_REPLY));
        let mut reply = Reply {
            bytes: Vec::new(),
            reserved: Reservation(&USED, 0),
        };
        let text = "x".repeat(6000);
        assert!(serde_json::to_writer(&mut reply, &text).is_err());
        assert!(reply.bytes.len() < 4096);
        drop(other);
        reply.bytes.clear();
        serde_json::to_writer(&mut reply, &text).unwrap();
        assert_eq!(reply.bytes.len(), text.len() + 2);
        assert!(reply.bytes.capacity() <= reply.reserved.1);
    }

    #[test]
    fn observing_never_keeps_a_service_open_or_exempts_an_edit() {
        let requests = Arc::new(AtomicUsize::new(0));
        let expired = Instant::now() - Duration::from_secs(1);
        let mut last = expired;
        for op in ["snapshot", "events", "read", "search"] {
            let packet = json!({"observe":true,"request":{"op":op}});
            assert!(track(&packet, &requests, &mut last).is_none());
            assert_eq!(last, expired);
        }
        let events = json!({"request":{"op":"events","waitMs":60000}});
        assert!(track(&events, &requests, &mut last).is_none());
        assert!(last > expired);
        last = expired;
        let edit = json!({"observe":true,"request":{"op":"write"}});
        let work = track(&edit, &requests, &mut last);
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
        // A refused client may not read its reply until after another
        // request has connected. Neither client should block the other.
        let slow = channel::test_connect(&inbox)?;
        let refused = listener.accept()?.unwrap();
        listener.respond(Arc::new(refused), json!({"error":"busy"}))?;
        let peer = channel::test_connect(&inbox)?;
        let stream = listener.accept()?.unwrap();
        assert_eq!(
            Frame::default().receive(&slow, 1024)?,
            Some(json!({"error":"busy"}))
        );
        drop(slow);
        assert!(!channel::closed(&stream));
        let mut frame = Frame::default();
        let mut writer = &peer;
        writer.write_all(&[0, 0])?;
        assert!(frame.receive(&stream, 4)?.is_none());
        writer.write_all(&[0, 2, b'{'])?;
        assert!(frame.receive_when(&stream, 4, |_| false)?.is_none());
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
