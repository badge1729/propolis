use crate::{
    protocol::{MAX_SEARCH_HITS, Op, Query, SearchOptions},
    store::{SessionRoot, Store},
    transport::{self, catalog::Inventory},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashSet},
    fmt::Display,
    io::{self, BufReader, Read},
    path::{Path, PathBuf},
    sync::mpsc::{Sender, channel},
    thread,
    time::{Duration, Instant},
};

fn project_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

// A verifier can disappear or return without appending an event. Only
// reuse a cursor when the next frame has the same verification authority.
#[derive(Clone, Copy, Debug)]
struct Cursor {
    sequence: u64,
    guard: Option<[u8; 32]>,
    recheck: Instant,
    live: bool,
}

impl Cursor {
    const RECHECK: Duration = Duration::from_secs(6);

    // A quiet event stream cannot tell us that Lean changed. Re-arm even
    // when the periodic check returns no frame.
    fn poll(&mut self, now: Instant) -> Self {
        let previous = *self;
        if now >= self.recheck {
            self.recheck = now + Self::RECHECK;
        }
        previous
    }

    fn from_frame(frame: &Value) -> Option<Self> {
        Some(Self {
            sequence: frame["events"].as_array()?.last()?["seq"].as_u64()?,
            live: frame["saved"] != true,
            guard: frame["pageGuard"]
                .as_str()
                .and_then(|s| hex::decode(s).ok()?.try_into().ok()),
            recheck: Instant::now() + Self::RECHECK,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    Live,
    Saved,
    Unavailable,
}

// The renderer gets only the selector. Project paths stay in the host.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(transparent)]
struct Target {
    #[serde(skip)]
    project: PathBuf,
    #[serde(skip)]
    root: String,
    selector: String,
    #[serde(skip)]
    source: Source,
}

impl Target {
    fn read(&self, cursor: Option<Cursor>) -> Result<Option<Value>> {
        if self.source == Source::Live
            && let Ok(frame) = self.live_frame(cursor.filter(|c| c.live))
        {
            return Ok(frame);
        }
        // If a service disappears, follow only the same project and root.
        let since = cursor.filter(|c| !c.live).map(|c| c.sequence);
        let mut frame = Store::observed_snapshot(&self.project, &self.root, since)?;
        if let Some(data) = &mut frame {
            data["saved"] = json!(true);
            data["liveUnavailable"] = json!(self.source != Source::Saved);
        }
        Ok(frame)
    }

    fn live_frame(&self, cursor: Option<Cursor>) -> Result<Option<Value>> {
        let mut request = json!({"op":"snapshot","root":self.root,"compact":true});
        if let Some(c) = cursor {
            if Instant::now() < c.recheck {
                let delta = transport::observe(
                    &self.project,
                    json!({"op":"events", "root":self.root, "since":c.sequence, "limit":1, "waitMs":1500}),
                )?;
                if delta["events"].as_array().is_some_and(Vec::is_empty) {
                    return Ok(None);
                }
            }
            if let Some(guard) = c.guard {
                request["pageGuard"] = hex::encode(guard).into();
                request["since"] = c.sequence.into();
            }
        }
        let mut data = transport::observe(&self.project, request)?;
        if data["unchanged"] == true {
            return Ok(None);
        }
        if data["document"].is_object() {
            return Ok(Some(data));
        }
        ensure!(
            data["root"] == self.root && data["records"].is_array(),
            "Requested investigation unavailable"
        );
        data["saved"] = json!(false);
        Ok(Some(data))
    }
}

// These are the only document requests the renderer may issue. The bridge
// owns the selected database, root, operation, search scope and result limit.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Lookup {
    Detail {
        generation: uuid::Uuid,
        request: u64,
        selector: String,
        id: String,
        revision: i64,
        job: Option<String>,
    },
    Search {
        generation: uuid::Uuid,
        request: u64,
        selector: String,
        query: String,
    },
}

// Do not forward generated Lean source, project paths or the job spec.
// Keep only the fields used to render the selected document and its evidence.
fn document(mut row: Value) -> Result<Value> {
    // The renderer only displays a witness. Parsing it as JavaScript numbers
    // would silently round integers above 2^53.
    if !row["witness"].is_null() {
        row["witnessText"] = serde_json::to_string_pretty(&row["witness"])?.into();
    }
    let mut keep = |path: &str, fields: &str| {
        if let Some(object) = row.pointer_mut(path).and_then(Value::as_object_mut) {
            object.retain(|key, _| {
                fields
                    .split_ascii_whitespace()
                    .any(|name| name == key.as_str())
            });
        }
    };
    keep(
        "",
        "id revision job status content formal modules proposition scope witnessText result check \
         title kind tag agent area language updated links objectiveReview previouslyChecked proofTrace",
    );
    keep("/job", "id status");
    keep(
        "/objectiveReview",
        "root opening acceptedRevision changes correspondence",
    );
    keep("/objectiveReview/opening", "title text");
    keep(
        "/check",
        "revision error errors gaps goals warnings info reason exports elapsedMs verification proofTrace",
    );
    keep(
        "/result",
        "output stderr error warning environment exitCode",
    );
    keep(
        "/result/environment",
        "version language os arch timeoutMs inputsHash sourceHash",
    );
    Ok(row)
}

impl Lookup {
    fn reply(self, data: Option<Value>) -> Value {
        let (Self::Detail {
            generation,
            request,
            selector,
            ..
        }
        | Self::Search {
            generation,
            request,
            selector,
            ..
        }) = self;
        let mut reply =
            json!({"type":"lookup","generation":generation,"request":request,"selector":selector});
        reply["data"] = data.unwrap_or(Value::Null);
        reply
    }

    fn read(&self, target: &Target, live: bool) -> Result<Value> {
        let (Self::Detail { selector, .. } | Self::Search { selector, .. }) = self;
        ensure!(*selector == target.selector, "Workspace selection changed");
        let Target { project, root, .. } = target;
        // A service can disappear between receiving a frame and opening a
        // document, including while updates are paused.
        let service = |q: &Query| {
            if live {
                transport::observe(project, q.request()).ok()
            } else {
                None
            }
        };
        match self {
            Self::Detail {
                id, revision, job, ..
            } => {
                ensure!(*revision > 0 && !id.is_empty(), "Missing record revision");
                let q = Query {
                    op: Op::Read,
                    root: Some(root.clone()),
                    id: Some(id.clone()),
                    revision: Some(*revision),
                    job: job.clone(),
                    detail: true,
                    ..Default::default()
                };
                let data = match service(&q) {
                    Some(row) => row,
                    None => Store::observer(project)?.read_selected(root, id, &q, None)?,
                };
                ensure!(
                    data["id"] == *id && data["revision"] == *revision && data["root"] == *root,
                    "Requested revision unavailable"
                );
                document(data)
            }
            Self::Search { query, .. } => {
                let q = Query {
                    op: Op::Search,
                    root: Some(root.clone()),
                    search: SearchOptions {
                        term: Some(query.clone()),
                        project_files: Some(false),
                        mathlib: false,
                    },
                    limit: Some(MAX_SEARCH_HITS),
                    ..Default::default()
                };
                if let Some(page) = service(&q) {
                    return Ok(page);
                }
                let mut search = crate::views::Search::new(&q)?;
                Store::observer(project)?.search(root, &mut search, None)?;
                Ok(search.finish(project))
            }
        }
    }
}

#[derive(Serialize, PartialEq)]
struct Entry {
    #[serde(rename = "selector")]
    target: Target,
    project: String,
    title: String,
    agent: String,
    updated: String,
    files: i64,
}

#[derive(Default, PartialEq)]
struct Catalog {
    sessions: Vec<Entry>,
    saved: Vec<Entry>,
    local_error: bool,
}

impl Catalog {
    fn add(
        &mut self,
        path: &Path,
        source: Source,
        label: &str,
        rows: impl IntoIterator<Item = SessionRoot>,
    ) {
        let key = transport::project_key(path);
        let group = if source == Source::Live {
            &mut self.sessions
        } else {
            &mut self.saved
        };
        for row in rows {
            let target = Target {
                project: path.into(),
                selector: format!("{key}:{}", row.id),
                root: row.id,
                source,
            };
            group.push(Entry {
                target,
                project: label.into(),
                title: row.title,
                agent: row.agent,
                updated: row.updated,
                files: row.files,
            });
        }
    }

    fn scan(project: &Path, library: Option<&Path>, inventory: &mut Inventory) -> Self {
        let recent = transport::recent_projects().unwrap_or_default();
        Self::collect(project, library, recent, |p| inventory.inspect(p, true))
    }

    fn collect(
        project: &Path,
        library: Option<&Path>,
        recent: Vec<PathBuf>,
        mut inspect: impl FnMut(&Path) -> Option<transport::catalog::Session>,
    ) -> Self {
        let mut paths: BTreeSet<_> = recent.into_iter().chain([project.to_owned()]).collect();
        if let Some(base) = library {
            discover(base, &mut paths);
        }
        let mut names = HashSet::new();
        let mut duplicates = HashSet::new();
        let mut catalog = Self::default();
        let mut seen = HashSet::from([transport::project_key(project)]);
        paths.retain(|path| {
            if path != project && !seen.insert(transport::project_key(path)) {
                return false;
            }
            let database = Store::database_exists(path);
            if path == project && database.is_err() {
                catalog.local_error = true;
            }
            if !database.unwrap_or(false) {
                return false;
            }
            let name = project_name(path);
            if !names.insert(name.clone()) {
                duplicates.insert(name);
            }
            true
        });
        // Read activity timestamps from the committed event stream. Polling
        // every service would reset its idle timer just to populate the picker.
        for path in paths {
            let local = path == project;
            let mut label = project_name(&path);
            if duplicates.contains(&label) {
                let key = transport::project_key(&path);
                label = format!("{label} · {}", &key[..6]);
            }
            if let Some(row) = inspect(&path) {
                if let Some(rows) = row.investigations {
                    let source = match row.status {
                        "running" => Source::Live,
                        "saved" => Source::Saved,
                        _ => Source::Unavailable,
                    };
                    catalog.add(&path, source, &label, rows);
                } else if local {
                    catalog.local_error = true;
                }
            }
        }
        for group in [&mut catalog.sessions, &mut catalog.saved] {
            group.sort_by(|a, b| b.updated.cmp(&a.updated));
        }
        catalog
    }

    fn select(
        &self,
        project: &Path,
        launch: (bool, Option<uuid::Uuid>),
        selector: &str,
        current: Option<&Target>,
    ) -> Option<Target> {
        // Once connected, follow this investigation through a service
        // restart even if a different project becomes more active.
        if let Some(target) = current.filter(|t| t.source == Source::Live) {
            return Some(target.clone());
        }
        let mut entries = self
            .sessions
            .iter()
            .chain(&self.saved)
            .map(|entry| &entry.target);
        let (local, root) = launch;
        let selected = if !selector.is_empty() {
            entries.find(|t| t.selector == selector)
        } else if let Some(root) = root {
            let id = root.to_string();
            entries.find(|t| t.project == project && t.root == id)
        } else if local {
            entries.find(|t| t.project == project)
        } else {
            // Prefer attached services to disk snapshots. Within each group
            // use the local project first, then the most recent activity.
            [&self.sessions, &self.saved].into_iter().find_map(|group| {
                group
                    .iter()
                    .find(|e| e.target.project == project)
                    .or_else(|| group.first())
                    .map(|e| &e.target)
            })
        };
        selected.or(current).cloned()
    }
}

// Search only an explicitly trusted library and project groups beneath it.
// Never descend into project builds or follow links.
fn discover(base: &Path, paths: &mut BTreeSet<PathBuf>) {
    let mut entries = walkdir::WalkDir::new(base)
        .max_depth(2)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            entry.file_type().is_dir()
                && !entry.path_is_symlink()
                && (entry.depth() == 0 || !entry.file_name().to_string_lossy().starts_with('.'))
        });
    while let Some(entry) = entries.next() {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if Store::database_exists(path).unwrap_or(false) {
            if entry.depth() < 2 {
                entries.skip_current_dir();
            }
            paths.insert(path.to_owned());
        }
    }
}

enum Message {
    Export(String),
    Import,
    Picked(Result<String>),
    Transferred(Result<String>),
    Observe(String),
    Pause,
    Sessions,
    Closed,
    Lookup(Lookup),
    Reply(Value),
    Catalog(Catalog, Inventory, bool),
    Frame(u64, Result<Option<Value>>),
}

fn receive(input: impl Read, send: Sender<Message>) {
    // A native import can return two filesystem paths in a single message.
    const LIMIT: usize = 256 * 1024;
    let mut reader = BufReader::new(input);
    let mut bytes = Vec::new();
    while let Ok(true) = transport::read_line(&mut reader, &mut bytes, LIMIT) {
        if bytes.len() > LIMIT {
            if bytes.starts_with(b"@pick") {
                let _ = send.send(Message::Picked(Err(anyhow::anyhow!(
                    "Dialog reply too long"
                ))));
            }
            continue;
        }
        let Ok(line) = std::str::from_utf8(&bytes) else {
            continue;
        };
        // Native dialog replies are outside the WebView JSON protocol.
        let picked = match line.split_once('\t') {
            Some(("@picked", paths)) => Some(Ok(paths.into())),
            Some(("@pick-error", message)) => Some(Err(anyhow::anyhow!("{message}"))),
            _ => None,
        };
        if let Some(result) = picked {
            if send.send(Message::Picked(result)).is_err() {
                return;
            }
            continue;
        }
        if line.len() > 8192 {
            continue;
        }
        let Ok(q) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let message = match (q["type"].as_str(), q["root"].as_str()) {
            (Some("export"), Some(key)) => Message::Export(key.into()),
            (Some("import"), _) => Message::Import,
            (Some("observe"), Some(root)) => Message::Observe(root.into()),
            (Some("pause"), _) => Message::Pause,
            (Some("sessions"), _) => Message::Sessions,
            _ => match serde_json::from_value(q) {
                Ok(query) => Message::Lookup(query),
                Err(_) => continue,
            },
        };
        if send.send(message).is_err() {
            return;
        }
    }
    let _ = send.send(Message::Closed);
}

// Only another local launcher can supply these paths. The renderer can
// still select only entries in the trusted catalog.
#[derive(Serialize, Deserialize)]
pub(super) struct Activation {
    pub(super) project: Option<PathBuf>,
    #[serde(default)]
    pub(super) explicit: bool,
    pub(super) library: Option<PathBuf>,
    pub(super) root: Option<uuid::Uuid>,
}

fn take_activation(path: &Path) -> Option<Activation> {
    if !path.is_file() {
        return None;
    }
    let claimed = path.with_extension("opening");
    std::fs::rename(path, &claimed).ok()?;
    let data = transport::read_json(&claimed, 256 * 1024);
    let _ = std::fs::remove_file(claimed);
    data.ok()
}

pub(super) fn mark_shown(activation: &Path) -> Result<()> {
    transport::publish(&activation.with_extension("shown"), b"")
}

enum Transfer {
    Export(PathBuf),
    Import,
}

// The viewer process may exit as soon as monitor returns, including on pipe
// errors. Finish any archive write and cleanup before releasing the viewer.
struct TransferWorker(Option<thread::JoinHandle<()>>);

impl Drop for TransferWorker {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            let _ = handle.join();
        }
    }
}

impl Transfer {
    fn run(self, paths: &str) -> Result<String> {
        match self {
            Self::Export(project) => {
                crate::portable::pack(&project, Path::new(paths))?;
                Ok("Project exported.".into())
            }
            Self::Import => {
                let (file, dest) = paths
                    .split_once('\t')
                    .ok_or_else(|| anyhow::anyhow!("Missing destination"))?;
                let dest = Path::new(dest);
                crate::portable::restore(Path::new(file), dest)?;
                if std::env::current_exe()
                    .map_err(anyhow::Error::from)
                    .and_then(|exe| transport::catalog::remember(&exe, dest))
                    .is_err()
                {
                    return Ok(format!(
                        "Restored {}. Open the project manually because the recent list could not be updated.",
                        project_name(dest)
                    ));
                }
                Ok(format!("Imported {}.", project_name(dest)))
            }
        }
    }
}

pub(super) fn monitor(
    mut project: PathBuf,
    mut library: Option<PathBuf>,
    mut launch: (bool, Option<uuid::Uuid>),
    activation: Option<&Path>,
    input: impl Read + Send + 'static,
    mut emit: impl FnMut(&dyn Display) -> io::Result<()>,
) -> Result<()> {
    let (send, events) = channel();
    let reader = send.clone();
    thread::spawn(move || receive(input, reader));

    let (mut root, mut last_empty) = (String::new(), Value::Null);
    let (mut paused, mut generation, mut need_sessions) = (true, 0u64, false);
    let mut scanning = false;
    let mut frames = BTreeSet::new();
    let (mut next_scan, mut next_frame) = (Instant::now(), Instant::now());
    let mut cursor: Option<Cursor> = None;
    let mut catalog: Option<Catalog> = None;
    let mut inventory = Inventory::default();
    let mut refresh_saved = Instant::now();
    let mut target: Option<Target> = None;
    // A catalog rescan can choose a new investigation before its first
    // frame arrives. Until then all clicks still belong to the old frame.
    let mut displayed: Option<(Target, bool)> = None;
    let mut ready = activation;
    let mut dialog = None;
    let mut transfer = TransferWorker(None);
    let mut busy = false;
    let mut pending: [Option<Lookup>; 2] = [None, None];
    loop {
        let now = Instant::now();
        if !scanning
            && catalog.is_some()
            && let Some(request) = activation.and_then(take_activation)
        {
            emit(&"@activate")?;
            if let Some(path) = request.project {
                project = path;
                launch = (request.explicit, request.root);
                library = request.library;
                catalog = None;
                target = None;
                cursor = None;
                generation += 1;
                pending = [None, None];
                root.clear();
                last_empty = Value::Null;
                paused = false;
                next_frame = now;
                next_scan = now;
                emit(&json!({"type":"select"}))?;
            }
        }
        if !scanning && (need_sessions || (!paused && now >= next_scan)) {
            scanning = true;
            // A refresh requested during this scan still needs a new scan,
            // especially if an import finishes while updates are paused.
            let requested = std::mem::take(&mut need_sessions);
            let (path, channel) = (project.clone(), send.clone());
            let base = library.clone();
            // Only saved picker labels can be reused. Always recheck leases,
            // live investigations, selected frames and explicit refreshes.
            if requested || catalog.is_none() || now >= refresh_saved {
                inventory = Inventory::default();
                refresh_saved = now + Duration::from_secs(30);
            }
            let mut index = std::mem::take(&mut inventory);
            thread::spawn(move || {
                let catalog = Catalog::scan(&path, base.as_deref(), &mut index);
                let _ = channel.send(Message::Catalog(catalog, index, requested));
            });
        }
        // A switch can overtake one slow read. Further switches coalesce
        // until a worker returns, even when the user comes back to the same ID.
        let poll = !paused
            && root != "home"
            && catalog.is_some()
            && frames.len() < 2
            && !frames.contains(&generation);
        if poll && now >= next_frame {
            frames.insert(generation);
            if let Some(current) = target.clone() {
                let channel = send.clone();
                let since = cursor.as_mut().map(|c| c.poll(now));
                thread::spawn(move || {
                    let _ = channel.send(Message::Frame(generation, current.read(since)));
                });
            } else {
                // No target can appear before the next catalog poll.
                let _ = send.send(Message::Frame(generation, Ok(Some(Value::Null))));
            }
        }
        // Keep at most one read in flight and only the newest queued request
        // of each kind. A slow search must not stall switching or pause.
        if !busy && let Some(query) = pending.iter_mut().find_map(Option::take) {
            let channel = send.clone();
            let selected = displayed.clone();
            busy = true;
            thread::spawn(move || {
                let data = selected.and_then(|(t, live)| query.read(&t, live).ok());
                let _ = channel.send(Message::Reply(query.reply(data)));
            });
        }
        let mut delay = if activation.is_some() {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(60)
        };
        if !paused {
            if !scanning {
                delay = delay.min(next_scan.saturating_duration_since(now));
            }
            if poll && now < next_frame {
                delay = delay.min(next_frame.saturating_duration_since(now));
            }
        }
        let Ok(message) = events.recv_timeout(delay) else {
            continue;
        };
        match message {
            Message::Closed => break,
            Message::Pause => {
                paused = true;
                generation += 1;
            }
            Message::Observe(mut selected) => {
                // The first observe is the renderer's startup handshake.
                // Failed extraction, process creation and WebView2 startup
                // must leave a later automatic launch free to retry.
                if let Some(path) = ready.take() {
                    mark_shown(path)?;
                    if !launch.0 && launch.1.is_none() && library.is_none() && selected.is_empty() {
                        selected = "home".into();
                        emit(&json!({"type":"home"}))?;
                    }
                }
                if root != selected {
                    target = None;
                    pending = [None, None];
                }
                cursor = None;
                root = selected;
                target = catalog
                    .as_ref()
                    .and_then(|c| c.select(&project, launch, &root, target.as_ref()));
                generation += 1;
                last_empty = Value::Null;
                next_frame = Instant::now();
                paused = false;
            }
            Message::Sessions => need_sessions = true,
            Message::Export(_) | Message::Import if transfer.0.is_some() || dialog.is_some() => {
                continue;
            }
            Message::Export(key) => {
                let Some(entry) = catalog.as_ref().and_then(|c| {
                    c.sessions
                        .iter()
                        .chain(&c.saved)
                        .find(|e| e.target.selector == key)
                }) else {
                    emit(
                        &json!({"type":"transfer","message":"Session unavailable. Refresh and retry."}),
                    )?;
                    continue;
                };
                let path = &entry.target.project;
                let name = project_name(path).replace(['\t', '\r', '\n'], " ");
                emit(&format_args!("@export\t{name}"))?;
                dialog = Some(Transfer::Export(path.clone()));
            }
            Message::Import => {
                emit(&"@import")?;
                dialog = Some(Transfer::Import);
            }
            Message::Picked(paths) => {
                let Some(job) = dialog.take() else { continue };
                let channel = send.clone();
                transfer.0 = Some(thread::spawn(move || {
                    let result = match paths {
                        Ok(paths) if paths.is_empty() => Ok(String::new()),
                        Ok(paths) => job.run(&paths),
                        Err(error) => Err(error),
                    };
                    let _ = channel.send(Message::Transferred(result));
                }));
            }
            Message::Transferred(result) => {
                transfer.0 = None;
                need_sessions = true;
                let message = result.unwrap_or_else(|err| format!("{err:#}"));
                emit(&json!({"type":"transfer","message":message}))?;
            }
            Message::Lookup(query) => {
                let slot = usize::from(matches!(query, Lookup::Search { .. }));
                pending[slot] = Some(query);
            }
            Message::Reply(reply) => {
                busy = false;
                emit(&reply)?;
            }
            Message::Catalog(next, index, requested) => {
                inventory = index;
                scanning = false;
                next_scan = Instant::now() + Duration::from_secs(4);
                if !paused {
                    let choice = next.select(&project, launch, &root, target.as_ref());
                    if choice != target {
                        target = choice;
                        cursor = None;
                        generation += 1;
                        next_frame = Instant::now();
                    }
                }
                if requested || catalog.as_ref() != Some(&next) {
                    emit(&json!({"type":"sessions","sessions":next.sessions,"saved":next.saved}))?;
                }
                catalog = Some(next);
            }
            // Requests from a previous selection (including A→B→A) may complete late.
            Message::Frame(epoch, result) => {
                frames.remove(&epoch);
                if epoch != generation || paused {
                    continue;
                }
                if matches!(result, Ok(None)) {
                    // A direct SQLite reader returns immediately. Give the
                    // writer time to make progress without busy polling.
                    next_frame = Instant::now() + Duration::from_millis(900);
                    continue;
                }
                next_frame = Instant::now()
                    + Duration::from_millis(if result.is_err() {
                        1200
                    } else if target.is_some() {
                        180
                    } else {
                        4000
                    });
                let c = catalog.as_ref().expect("frames use a ready catalog");
                let unavailable = result.is_err()
                    || target.is_none()
                        && (!root.is_empty() || launch.1.is_some() || c.local_error);
                let mut data = result.ok().flatten().unwrap_or(Value::Null);
                if data["document"].is_object() {
                    let Some(guard) = cursor.and_then(|c| c.guard) else {
                        cursor = None;
                        continue;
                    };
                    data["baseGuard"] = hex::encode(guard).into();
                }
                cursor = Cursor::from_frame(&data);
                let observed = target
                    .as_ref()
                    .map(|t| project_name(&t.project))
                    .or_else(|| (launch.0 || launch.1.is_some()).then(|| project_name(&project)));
                let mut message = json!({"type":"state","root":root,
                    "selector":target.as_ref().map(|t| &t.selector),
                    "observedProject":observed,"unavailable":unavailable});
                message["data"] = data;
                if message != last_empty {
                    emit(&message)?;
                    displayed = target.clone().map(|t| (t, cursor.is_some_and(|c| c.live)));
                    // A cursor already suppresses unchanged snapshots. Keep
                    // only the empty state, never a second workspace image.
                    last_empty = if message["data"].is_null() {
                        message
                    } else {
                        Value::Null
                    };
                }
            }
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_activation_is_delivered_once_to_the_existing_monitor() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("activate");
        let request = Activation {
            project: Some(temp.path().into()),
            explicit: true,
            library: Some(temp.path().join("library")),
            root: None,
        };
        transport::publish(&path, &serde_json::to_vec(&request)?)?;
        let forwarded = take_activation(&path).unwrap();
        assert_eq!(forwarded.project, request.project);
        assert!(forwarded.explicit);
        assert_eq!(forwarded.library, request.library);
        assert_eq!(forwarded.root, request.root);
        assert!(take_activation(&path).is_none());
        Ok(())
    }

    #[test]
    fn closing_an_idle_renderer_closes_the_monitor() {
        monitor(
            PathBuf::new(),
            None,
            (false, None),
            None,
            std::io::empty(),
            |_| Ok(()),
        )
        .unwrap();
    }

    #[test]
    fn library_follows_the_latest_committed_investigation_without_starting_a_writer() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let local = dir.path().join("launcher");
        let library = dir.path().join("research");
        let latest = library.join("group").join("second");
        let first = library.join("first");
        let hidden = library.join(".private");
        let deep = library.join("group").join("nested").join("ignored");
        // The two visible databases intentionally share a root ID.
        let mut writers = Vec::new();
        for path in [&first, &latest, &hidden, &deep] {
            let db = Store::open(path, false)?;
            db.append(
                &crate::Record {
                    id: "same".into(),
                    root: "same".into(),
                    revision: 1,
                    version: 1,
                    title: project_name(path),
                    body: crate::Body::from(crate::Kind::from("problem")),
                    updated: "2026-01-01".into(),
                    ..Default::default()
                },
                "start",
            )?;
            writers.push(db);
        }
        let mut note = crate::Record {
            id: "@1".into(),
            root: "same".into(),
            revision: 1,
            version: 1,
            title: "update".into(),
            body: crate::Body::from(crate::Kind::from("note")),
            updated: "2026-01-02".into(),
            ..Default::default()
        };
        writers[1].append(&note, "write")?;
        let catalog = Catalog::collect(&local, Some(&library), vec![latest.clone()], |p| {
            Inventory::default().inspect(p, true)
        });
        assert_eq!(catalog.saved.len(), 2);
        assert_eq!(catalog.saved[0].files, 2);
        let target = catalog.select(&local, (false, None), "", None).unwrap();
        assert_eq!(target.project, latest);
        let other = &catalog.saved[1].target.selector;
        assert_eq!(
            catalog
                .select(&local, (false, None), other, None)
                .unwrap()
                .project,
            first
        );
        assert!(
            catalog
                .select(&local, (false, None), "same", None)
                .is_none()
        );
        let initial = target.read(None)?.unwrap();
        assert_eq!(initial["saved"], true);
        assert_eq!(initial["objective"], "second");
        let since = Cursor::from_frame(&initial);
        assert!(target.read(since)?.is_none());
        note.revision = 2;
        note.version = 2;
        note.title = "edited".into();
        note.content = format!("{}Detailed argument", "α".repeat(9000));
        writers[1].append(&note, "edit")?;
        let update = target.read(since)?.unwrap();
        let records = update["records"].as_array().unwrap();
        let changed = records.iter().find(|row| row["id"] == "@1").unwrap();
        assert_eq!(changed["title"], "edited");
        assert!(changed.get("content").is_none());
        let detail = Lookup::Detail {
            generation: uuid::Uuid::new_v4(),
            request: 1,
            selector: target.selector.clone(),
            id: "@1".into(),
            revision: 2,
            job: None,
        };
        assert_eq!(detail.read(&target, false)?["content"], note.content);
        let search = Lookup::Search {
            generation: uuid::Uuid::new_v4(),
            request: 2,
            selector: target.selector.clone(),
            query: "argument".into(),
        };
        assert_eq!(search.read(&target, false)?["hits"][0]["id"], "@1");
        let foreign = &catalog.saved[1].target;
        assert!(detail.read(foreign, false).is_err());
        assert!(search.read(foreign, false).is_err());
        assert!(!latest.join(".propolis/service.lock").exists());
        assert!(!local.exists());
        Ok(())
    }

    #[test]
    fn viewer_discovers_an_agent_and_follows_the_same_revision_across_restart() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let project = transport::project_path(dir.path())?;
        let start = || -> Result<_> {
            let path = project.clone();
            let server = thread::spawn(move || transport::serve(&path, true));
            let limit = Instant::now() + Duration::from_secs(10);
            while !transport::service_running(&project)? {
                if server.is_finished() {
                    server.join().unwrap()?;
                    anyhow::bail!("Test service exited during startup");
                }
                ensure!(Instant::now() < limit, "Test service never became ready");
                thread::sleep(Duration::from_millis(20));
            }
            Ok(server)
        };
        let server = start()?;
        let opened = transport::request(&project, json!({"op":"open","objective":"Conjecture"}))?;
        let launcher = dir.path().join("unrelated");
        let target = Catalog::scan(&launcher, None, &mut Inventory::default())
            .select(&launcher, (false, None), "", None)
            .unwrap();
        assert_eq!(target.project, project);
        assert_eq!(target.root, opened["root"]);
        let mut frame = target.read(None)?.unwrap();
        for request in [
            json!({"op":"write","root":target.root,"content":"First"}),
            json!({"op":"write","root":target.root,"content":"Second","id":"@1","revision":1}),
        ] {
            let mut c = Cursor::from_frame(&frame).unwrap();
            c.recheck = Instant::now();
            let due = c.poll(c.recheck);
            assert_eq!(c.recheck, due.recheck + Cursor::RECHECK);
            let c = due;
            assert!(target.read(Some(c))?.is_none());
            transport::request(&project, request)?;
            let delta = target.read(Some(c))?.unwrap();
            assert_eq!(delta["since"], c.sequence);
            frame = target.read(None)?.unwrap();
            assert_eq!(
                delta["document"],
                *frame["records"].as_array().unwrap().last().unwrap()
            );
            assert_eq!(delta["pageGuard"], frame["pageGuard"]);
        }
        let live = Cursor::from_frame(&frame).unwrap();
        assert!(live.live);
        let absent = Lookup::Detail {
            generation: uuid::Uuid::new_v4(),
            request: 2,
            selector: target.selector.clone(),
            id: "@1".into(),
            revision: 2,
            job: Some(uuid::Uuid::new_v4().to_string()),
        };
        assert!(absent.read(&target, true).is_err());
        transport::stop(&project)?;
        server.join().unwrap()?;
        let selected = Lookup::Detail {
            generation: uuid::Uuid::new_v4(),
            request: 1,
            selector: target.selector.clone(),
            id: target.root.clone(),
            revision: 1,
            job: None,
        };
        assert_eq!(selected.read(&target, true)?["status"], "open");
        assert!(absent.read(&target, true).is_err());
        let fallback = target.read(Some(live))?.unwrap();
        assert_eq!(fallback["saved"], true);
        let stored = Cursor::from_frame(&fallback).unwrap();
        assert_eq!(live.sequence, stored.sequence);
        assert!(!stored.live);
        assert!(target.read(Some(stored))?.is_none());
        let restarted = start()?;
        let resumed = target.read(Some(stored))?.unwrap();
        transport::stop(&project)?;
        restarted.join().unwrap()?;
        assert_eq!(resumed["saved"], false);
        assert_eq!(resumed["root"], opened["root"]);
        assert_eq!(
            Cursor::from_frame(&resumed).unwrap().sequence,
            live.sequence
        );
        Ok(())
    }

    #[test]
    fn automatic_follow_finds_a_new_service_without_overriding_manual_choices() {
        let local = Path::new("local");
        let other = Path::new("other");
        let launch = (false, None);
        let mut picker = Catalog::default();
        assert!(picker.select(local, launch, "", None).is_none());
        let rows = || {
            [SessionRoot {
                id: "same".into(),
                ..Default::default()
            }]
        };
        picker.add(local, Source::Saved, "local", rows());
        let saved = picker.select(local, launch, "", None).unwrap();
        assert_eq!(saved.source, Source::Saved);
        picker.add(other, Source::Live, "other", rows());
        let live = picker.select(local, launch, "", Some(&saved)).unwrap();
        assert_eq!(live.project, other);
        assert_ne!(live.selector, saved.selector);
        let selected = picker
            .select(local, launch, &saved.selector, Some(&saved))
            .unwrap();
        assert_eq!(selected, saved);
        assert_eq!(picker.select(local, (true, None), "", None).unwrap(), saved);
        assert!(picker.select(local, launch, "../other", None).is_none());
        // An unrelated local service is never an excuse to switch away
        // from a connected project, even if that project just stopped.
        let mut refreshed = Catalog::default();
        refreshed.add(local, Source::Live, "local", rows());
        assert_eq!(
            refreshed.select(local, launch, "", Some(&live)).unwrap(),
            live
        );
        let resumed = refreshed
            .select(local, launch, &saved.selector, Some(&saved))
            .unwrap();
        assert_eq!(resumed.source, Source::Live);
        assert_eq!(resumed.selector, saved.selector);
        assert!(refreshed.saved.is_empty());
    }

    #[test]
    fn targeted_launch_waits_for_its_exact_project_and_investigation() {
        let project = Path::new("selected");
        let root = uuid::Uuid::new_v4();
        let launch = (true, Some(root));
        let mut picker = Catalog::default();
        let row = |id: String| {
            [SessionRoot {
                id,
                ..Default::default()
            }]
        };
        picker.add(
            Path::new("foreign"),
            Source::Live,
            "foreign",
            row(root.to_string()),
        );
        picker.add(project, Source::Live, "selected", row("other".into()));
        assert!(picker.select(project, launch, "", None).is_none());
        picker.add(project, Source::Live, "selected", row(root.to_string()));
        let chosen = picker.select(project, launch, "", None).unwrap();
        assert_eq!(chosen.project, project);
        assert_eq!(chosen.root, root.to_string());
        let manual = &picker.sessions[0].target;
        assert_eq!(
            picker
                .select(project, launch, &manual.selector, None)
                .as_ref(),
            Some(manual)
        );
    }

    #[test]
    fn a_damaged_workspace_is_not_an_empty_project() -> Result<()> {
        let project = tempfile::tempdir()?;
        let scan = || Catalog::collect(project.path(), None, vec![], |_| None);
        assert!(!scan().local_error);
        std::fs::create_dir(project.path().join(".propolis"))?;
        std::fs::write(project.path().join(crate::store::DB), [])?;
        assert!(scan().local_error);
        Ok(())
    }

    #[test]
    fn recent_and_live_paths_share_one_picker_row_without_opening_a_service() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let a = dir.path().join("group-one/project");
        let b = dir.path().join("group-two/project");
        for path in [&a, &b] {
            let db = Store::open(path, false)?;
            db.append(
                &crate::Record {
                    id: "same".into(),
                    root: "same".into(),
                    version: 1,
                    revision: 1,
                    title: "Shared title".into(),
                    body: crate::Body::from(crate::Kind::from("problem")),
                    ..Default::default()
                },
                "start",
            )?;
        }
        let recent = vec![a.clone(), b.clone()];
        let picker = Catalog::collect(&a, None, recent.clone(), |path| {
            let mut row = Inventory::default().inspect(path, true)?;
            row.status = if path == a { "running" } else { "incompatible" };
            Some(row)
        });
        assert_eq!(picker.sessions.len(), 1);
        assert_eq!(picker.saved.len(), 1);
        let live = &picker.sessions[0];
        let watched = &picker.saved[0];
        let fallback = watched.target.read(None)?.unwrap();
        assert_eq!(fallback["saved"], true);
        assert_eq!(fallback["liveUnavailable"], true);
        assert_ne!(live.project, watched.project);
        assert_ne!(live.target.selector, watched.target.selector);
        let public = json!(live);
        assert_eq!(public["selector"], live.target.selector);
        assert!(public.get("target").is_none() && public.get("root").is_none());
        assert!(!json!(live).to_string().contains("group-one"));
        let stopped = Catalog::collect(&a, None, recent, |p| Inventory::default().inspect(p, true));
        assert!(
            stopped
                .saved
                .iter()
                .all(|e| e.target.source == Source::Saved)
        );
        assert!(
            stopped
                .saved
                .iter()
                .any(|e| e.target.selector == live.target.selector)
        );
        assert!(!a.join(".propolis/service.lock").exists());
        assert!(!b.join(".propolis/service.lock").exists());
        Ok(())
    }

    #[test]
    fn document_keeps_user_evidence_without_runtime_paths_or_duplicate_source() -> Result<()> {
        let data = document(json!({
            "content":"exact h", "job":{"id":"one","status":"finished","project":"private"},
            "witness":{"n":9007199254740993u64},
            "objectiveReview":{"root":"r","opening":{"title":"Odd sums","formal":"A"},"current":"B","acceptedFormal":"B","acceptedRevision":2},
            "check":{"source":"generated", "localSource":"combined", "goals":["P"]},
            "result":{"output":"case","environment":{"os":"Windows","executable":"private","project":"private"}}
        }))?;
        assert_eq!(
            data,
            json!({
                "content":"exact h", "job":{"id":"one","status":"finished"},
                "witnessText":"{\n  \"n\": 9007199254740993\n}",
                "objectiveReview":{"root":"r","opening":{"title":"Odd sums"},"acceptedRevision":2},
                "check":{"goals":["P"]}, "result":{"output":"case","environment":{"os":"Windows"}}
            })
        );
        assert_eq!(document(json!({"witness":null}))?, json!({}));
        Ok(())
    }

    #[test]
    fn lookup_scope_and_operations_are_owned_by_the_monitor() {
        let generation = uuid::Uuid::new_v4();
        for extra in ["root", "project", "op", "projectFiles", "limit"] {
            let mut query = json!({"type":"search","generation":generation,"request":1,"selector":"project:root","query":"invariants"});
            query[extra] = json!("anything");
            assert!(serde_json::from_value::<Lookup>(query).is_err());
        }
        let request = json!({"type":"detail","generation":generation,"request":2,"selector":"project:root","id":"@1","revision":1});
        assert_eq!(
            serde_json::from_value::<Lookup>(request)
                .unwrap()
                .reply(None),
            json!({"type":"lookup","generation":generation,"request":2,"selector":"project:root","data":null})
        );
    }

    #[test]
    fn only_native_dialog_replies_supply_archive_paths() {
        let (send, events) = channel();
        let input = concat!(
            "{\"type\":\"export\",\"root\":\"key:id\",\"path\":\"ignored.prop\"}\n",
            "{\"type\":\"picked\",\"path\":\"ignored.prop\"}\n",
            "\"@picked\\tignored.prop\"\n",
            "@picked\tchosen.prop\n",
            "{\"type\":\"import\"}\n",
            "@picked\t\n",
            "@pick-error\tMissing picker\n",
        );
        let mut frames = vec![b'x'; 300 * 1024];
        frames.extend_from_slice(b"\n\xff\r\n");
        frames.extend_from_slice(input.as_bytes());
        receive(frames.as_slice(), send);
        assert!(matches!(events.recv(),Ok(Message::Export(s)) if s=="key:id"));
        assert!(matches!(events.recv(),Ok(Message::Picked(Ok(s))) if s=="chosen.prop"));
        assert!(matches!(events.recv(), Ok(Message::Import)));
        assert!(matches!(events.recv(),Ok(Message::Picked(Ok(s))) if s.is_empty()));
        assert!(matches!(events.recv(), Ok(Message::Picked(Err(_)))));
        assert!(matches!(events.recv(), Ok(Message::Closed)));
    }

    #[test]
    fn renderer_cannot_forward_workspace_commands() {
        let (send, events) = channel();
        receive(b"oops\n{\"op\":\"create\"}\n{\"type\":\"observe\",\"root\":\"first\"}\n{\"type\":\"pause\"}\n{\"type\":\"sessions\"}\n".as_slice(),send);
        assert!(matches!(events.recv(),Ok(Message::Observe(s)) if s=="first"));
        assert!(matches!(events.recv(), Ok(Message::Pause)));
        assert!(matches!(events.recv(), Ok(Message::Sessions)));
        assert!(matches!(events.recv(), Ok(Message::Closed)));
    }
}
