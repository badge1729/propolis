//! The local service owns one writer and serves one request per connection.
use super::{
    Endpoint, HANDSHAKE, MAX_REPLY, MAX_REQUEST, TRANSFER, lockfile, marker, project_path, receive,
    send, session_dir, write_frame,
};
use crate::Workspace;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::Path,
    sync::{
        Arc, Weak,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const IDLE: Duration = Duration::from_secs(30 * 60);
const MAX_CLIENTS: usize = 128;

fn send_result(stream: &mut TcpStream, result: Result<Value>) -> Result<()> {
    let mut reply = json!({});
    match result {
        Ok(answer) => reply["answer"] = answer,
        Err(e) => reply["error"] = format!("{e:#}").into(),
    }
    let payload = serde_json::to_vec(&reply)?;
    if payload.len() > MAX_REPLY {
        return send(
            stream,
            &json!({"error":format!(
                "Reply exceeds {MAX_REPLY} bytes. Read a smaller page and check history before retrying an edit."
            )}),
            MAX_REPLY,
        );
    }
    write_frame(stream, &payload)
}

struct Active(Arc<AtomicUsize>);
impl Drop for Active {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

fn peer(
    mut stream: TcpStream,
    endpoint: &Endpoint,
    workspace: Weak<Workspace>,
    stop: mpsc::Sender<TcpStream>,
) -> Result<()> {
    // Winsock inherits the listener's nonblocking mode on accept.
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(HANDSHAKE))?;
    stream.set_write_timeout(Some(TRANSFER))?;
    let mut key = [0; 16];
    stream.read_exact(&mut key)?;
    ensure!(key == *endpoint.client.as_bytes(), "Unauthorized");
    stream.write_all(endpoint.server.as_bytes())?;
    stream.set_read_timeout(Some(TRANSFER))?;
    let mut packet = match receive(&mut stream, MAX_REQUEST) {
        Ok(packet) => packet,
        Err(e) => return send_result(&mut stream, Err(e.context("Invalid request frame"))),
    };
    if packet["ping"] == true {
        return Ok(());
    }
    if packet["stop"] == true {
        let _ = stop.send(stream);
        return Ok(());
    }
    // Socket reads and writes may stall. Hold the database only for the
    // request itself so another service can open it as soon as stop returns.
    let result = packet
        .get_mut("request")
        .context("Missing request")
        .and_then(|q| {
            workspace
                .upgrade()
                .context("Service stopping")?
                .handle(q.take())
        });
    send_result(&mut stream, result)
}

pub fn serve(project: &Path, auto: bool) -> Result<()> {
    let project = project_path(project)?;
    let lock = lockfile(&project, "service.lock")?;
    fs2::FileExt::try_lock_exclusive(&lock)
        .context("A Propolis service is already running for this project")?;
    let dir = session_dir()?;
    let path = marker(&dir, &project);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let endpoint = Arc::new(Endpoint {
        project: project.clone(),
        port: listener.local_addr()?.port(),
        client: Uuid::new_v4(),
        server: Uuid::new_v4(),
    });
    let workspace = Arc::new(Workspace::open(&project, false)?);
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(&mut file, endpoint.as_ref())?;
    file.persist(&path)?;
    let (stop_tx, stop_rx) = mpsc::channel();
    let active = Arc::new(AtomicUsize::new(0));
    let result = listen(
        listener, auto, &endpoint, &workspace, &active, stop_tx, &stop_rx,
    );
    // Unpublish before releasing the lock, even if accept or startup failed.
    let _ = fs::remove_file(&path);
    workspace.shutdown();
    let shutdown = Instant::now();
    while active.load(Ordering::Acquire) != 0 && shutdown.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(5));
    }
    drop(workspace);
    drop(lock);
    for mut stream in result?.into_iter().chain(stop_rx.try_iter()) {
        let _ = send_result(&mut stream, Ok(json!({"status":"stopped"})));
    }
    Ok(())
}

fn listen(
    listener: TcpListener,
    auto: bool,
    endpoint: &Arc<Endpoint>,
    workspace: &Arc<Workspace>,
    active: &Arc<AtomicUsize>,
    stop_tx: mpsc::Sender<TcpStream>,
    stop_rx: &mpsc::Receiver<TcpStream>,
) -> Result<Option<TcpStream>> {
    if !auto {
        let mut out = io::stdout().lock();
        writeln!(
            out,
            "{}",
            json!({"status":"listening","project":endpoint.project})
        )?;
        out.flush()?;
    }
    let mut last = Instant::now();
    let mut last_client = last;
    loop {
        if let Ok(stream) = stop_rx.try_recv() {
            return Ok(Some(stream));
        }
        match listener.accept() {
            Ok((stream, addr)) => {
                if !addr.ip().is_loopback() || active.load(Ordering::Acquire) >= MAX_CLIENTS {
                    continue;
                }
                active.fetch_add(1, Ordering::Relaxed);
                let guard = Active(active.clone());
                let workspace = Arc::downgrade(workspace);
                let endpoint = endpoint.clone();
                let stop = stop_tx.clone();
                let _ = thread::Builder::new()
                    .name("propolis-client".into())
                    .spawn(move || {
                        let _guard = guard;
                        let _ = peer(stream, &endpoint, workspace, stop);
                    });
                last_client = Instant::now();
                last = last_client;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if auto && last.elapsed() >= IDLE {
                    if active.load(Ordering::Acquire) == 0 && !workspace.busy() {
                        return Ok(None);
                    }
                    last = Instant::now();
                }
                let delay = if last_client.elapsed() < Duration::from_secs(1) {
                    2
                } else {
                    25
                };
                if let Ok(stream) = stop_rx.recv_timeout(Duration::from_millis(delay)) {
                    return Ok(Some(stream));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
}
