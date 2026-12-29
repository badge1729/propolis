use crate::{store::Store, transport};
use anyhow::{Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Source {
    Service,
    Saved,
    Watching,
}

// A verifier can disappear or return without appending an event. Only
// reuse a cursor when the next frame has the same verification authority.
#[derive(Clone, Copy, Debug)]
struct Cursor {
    sequence: u64,
    live: bool,
}

impl Cursor {
    fn from_frame(frame: &Value) -> Option<Self> {
        Some(Self {
            sequence: frame["events"].as_array()?.last()?["seq"].as_u64()?,
            live: frame["saved"] != true && frame["watching"] != true,
        })
    }
}

#[derive(Clone, Debug)]
struct Target {
    project: PathBuf,
    root: String,
    selector: String,
    source: Source,
}

impl Target {
    fn read(&self, cursor: Option<Cursor>) -> Result<Option<Value>> {
        if self.source == Source::Service
            && let Ok(frame) = self.live_frame(cursor.filter(|c| c.live).map(|c| c.sequence))
        {
            return Ok(frame);
        }
        // If a service disappears, follow only the same project and root.
        let since = cursor.filter(|c| !c.live).map(|c| c.sequence);
        let mut frame = Store::observed_snapshot(&self.project, &self.root, since)?;
        if let Some(data) = &mut frame {
            data["saved"] = json!(self.source == Source::Saved);
            data["watching"] = json!(self.source != Source::Saved);
        }
        Ok(frame)
    }

    fn live_frame(&self, cursor: Option<u64>) -> Result<Option<Value>> {
        // Avoid serializing the entire investigation and rescanning its
        // Lean project on every tick. A periodic full read also notices
        // source edits made outside Propolis, which have no event.
        if let Some(since) = cursor {
            let delta = transport::observe(
                &self.project,
                json!({"op":"events", "root":self.root, "since":since, "limit":1, "waitMs":1500}),
            )?;
            if delta["events"].as_array().is_some_and(Vec::is_empty) {
                return Ok(None);
            }
        }
        let request = json!({"op":"snapshot","root":self.root});
        let mut data = transport::observe(&self.project, request)?;
        ensure!(
            data["root"] == self.root,
            "Requested investigation unavailable"
        );
        data["saved"] = json!(false);
        Ok(Some(data))
    }
}

/// Keep each picker row with its private target. Only the summary is sent
/// to the WebView, never the path used to open the project.
#[derive(Serialize)]
#[serde(transparent)]
struct Entry {
    #[serde(skip)]
    target: Target,
    summary: Value,
}

#[derive(Default)]
struct Catalog {
    sessions: Vec<Entry>,
    watching: Vec<Entry>,
    saved: Vec<Entry>,
    local_error: bool,
}

impl Catalog {
    fn add(&mut self, path: &Path, local: bool, live: bool, rows: &[Value]) {
        let key = crate::digest(path.as_os_str().as_encoded_bytes());
        let mut rows: Vec<_> = rows.iter().collect();
        rows.sort_by_key(|r| std::cmp::Reverse(r["updated"].as_str()));
        for (i, row) in rows.into_iter().enumerate() {
            let Some(id) = row["id"].as_str() else {
                continue;
            };
            let target = |source, selector| Target {
                project: path.into(),
                root: id.into(),
                source,
                selector,
            };
            if live {
                let target = target(Source::Service, format!("live:{key}:{id}"));
                self.sessions.push(Entry {
                    summary: json!({
                        "selector":target.selector,"project":project_name(path),"source":"Propolis",
                        "title":row["title"], "agent":row["agent"], "pending":row["pending"],
                        "local":local && i==0
                    }),
                    target,
                });
            }
            if local {
                self.saved.push(Entry {
                    target: target(Source::Saved, id.into()),
                    summary: json!({"root":id,"objective":row["title"],"updated":row["updated"]}),
                });
            }
        }
    }

    fn scan(project: &Path, library: Option<&Path>, include_others: bool) -> Self {
        let mut catalog = Self::default();
        let list = |path: &Path| -> Option<Vec<Value>> {
            let mut response = transport::observe(path, json!({"op":"list"})).ok()?;
            response["investigations"]
                .as_array_mut()
                .map(std::mem::take)
        };
        if let Some(rows) = list(project) {
            catalog.add(project, true, true, &rows);
        } else if project.join(".propolis/workspace.sqlite3").is_file() {
            match Store::observed_roots(project) {
                Ok(rows) => catalog.add(project, true, false, &rows),
                Err(_) => catalog.local_error = true,
            }
        }
        if include_others {
            for path in transport::live_projects().unwrap_or_default() {
                if path != project
                    && let Some(rows) = list(&path)
                {
                    catalog.add(&path, false, true, &rows);
                }
            }
            if let Some(base) = library {
                catalog.discover(base, project);
            }
        }
        catalog
    }

    // Search only the configured research folder, projects and project
    // groups. Never follow directory links or descend into project builds.
    fn discover(&mut self, base: &Path, local: &Path) {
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
            let home = path.join(".propolis");
            let file = home.join("workspace.sqlite3");
            if !file.is_file() || home.is_symlink() || file.is_symlink() {
                continue;
            }
            if entry.depth() < 2 {
                entries.skip_current_dir();
            }
            if path == local || self.sessions.iter().any(|e| e.target.project == path) {
                continue;
            }
            let Ok(roots) = Store::observed_roots(path) else {
                continue;
            };
            let key = crate::digest(path.as_os_str().as_encoded_bytes());
            for row in roots {
                let Some(id) = row["id"].as_str() else {
                    continue;
                };
                let target = Target {
                    project: path.to_owned(),
                    root: id.to_owned(),
                    selector: format!("watch:{key}:{id}"),
                    source: Source::Watching,
                };
                let mut summary = row;
                summary["selector"] = json!(target.selector);
                summary["project"] = json!(project_name(path));
                self.watching.push(Entry { summary, target });
            }
        }
        self.watching.sort_by(|a, b| {
            b.summary["updated"]
                .as_str()
                .cmp(&a.summary["updated"].as_str())
                .then_with(|| a.target.selector.cmp(&b.target.selector))
        });
    }

    // Waiting for a local service must not lose saved workspaces or evict
    // other projects from the picker between full refreshes.
    fn retain_unscanned(&mut self, previous: Self, project: &Path, scanned_others: bool) {
        if self.saved.is_empty() {
            self.saved = previous.saved;
        }
        if !scanned_others {
            self.watching = previous.watching;
            self.sessions.extend(
                previous
                    .sessions
                    .into_iter()
                    .filter(|e| e.target.project != project),
            );
        }
    }

    fn initial(&self, project: &Path) -> Option<Target> {
        self.resolve(project, "")
            .or_else(|| match self.sessions.as_slice() {
                [one] => Some(one.target.clone()),
                [] => self.watching.first().map(|e| e.target.clone()),
                _ => None,
            })
    }

    // Explicit selection can never fall back to another investigation.
    fn resolve(&self, project: &Path, selector: &str) -> Option<Target> {
        self.sessions
            .iter()
            .chain(&self.saved)
            .chain(&self.watching)
            .map(|entry| &entry.target)
            .find(|target| match selector {
                "" => target.project == project,
                "waiting" => target.project == project && target.source == Source::Service,
                id => id == target.selector,
            })
            .cloned()
    }
}

enum Message {
    Observe(String),
    Pause,
    Sessions,
    Closed,
    Catalog(Catalog, bool),
    Frame(u64, Result<Option<Value>>),
}

fn receive(input: impl Read, send: Sender<Message>) {
    for line in BufReader::new(input).lines().map_while(Result::ok) {
        if line.len() > 512 {
            continue;
        }
        let Ok(q) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let message = match (q["type"].as_str(), q["root"].as_str()) {
            (Some("observe"), Some(root)) => Message::Observe(root.into()),
            (Some("pause"), _) => Message::Pause,
            (Some("sessions"), _) => Message::Sessions,
            _ => continue,
        };
        if send.send(message).is_err() {
            return;
        }
    }
    let _ = send.send(Message::Closed);
}

pub(super) fn monitor(
    project: PathBuf,
    library: Option<PathBuf>,
    input: impl Read + Send + 'static,
    mut output: impl Write,
) -> Result<()> {
    let (send, events) = channel();
    let reader = send.clone();
    thread::spawn(move || receive(input, reader));

    let (mut root, mut last) = (String::new(), String::new());
    let (mut paused, mut generation, mut need_sessions) = (true, 0u64, false);
    let (mut scanning, mut fetching) = (false, false);
    let (mut next_scan, mut next_frame) = (Instant::now(), Instant::now());
    let mut recheck = Instant::now();
    let mut cursor = None;
    let mut catalog: Option<Catalog> = None;
    let mut target: Option<Target> = None;
    loop {
        let now = Instant::now();
        if !scanning && (need_sessions || (!paused && target.is_none() && now >= next_scan)) {
            scanning = true;
            let (path, channel) = (project.clone(), send.clone());
            let include_others = need_sessions || (root.is_empty() && library.is_some());
            let base = library.clone();
            thread::spawn(move || {
                let catalog = Catalog::scan(&path, base.as_deref(), include_others);
                let _ = channel.send(Message::Catalog(catalog, include_others));
            });
        }
        if !paused
            && !fetching
            && now >= next_frame
            && let Some(c) = &catalog
        {
            if target.is_none() {
                target = if root.is_empty() && library.is_some() {
                    c.initial(&project)
                } else {
                    c.resolve(&project, &root)
                };
            }
            fetching = true;
            if let Some(current) = target.clone() {
                let channel = send.clone();
                let since = if now < recheck { cursor } else { None };
                thread::spawn(move || {
                    let _ = channel.send(Message::Frame(generation, current.read(since)));
                });
            } else {
                // No target can appear before the next catalog poll.
                let _ = send.send(Message::Frame(generation, Ok(Some(Value::Null))));
            }
        }
        let mut delay = Duration::from_secs(60);
        if !paused {
            if !scanning && target.is_none() {
                delay = delay.min(next_scan.saturating_duration_since(now));
            }
            if !fetching && catalog.is_some() {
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
                fetching = false;
            }
            Message::Observe(selected) => {
                if root != selected || (!paused && !selected.is_empty()) {
                    target = None
                }
                root = selected;
                generation += 1;
                last.clear();
                cursor = None;
                next_frame = Instant::now();
                paused = false;
                fetching = false;
            }
            Message::Sessions => need_sessions = true,
            Message::Catalog(mut next, include_others) => {
                scanning = false;
                next_scan = Instant::now() + Duration::from_secs(4);
                if let Some(previous) = catalog.take() {
                    next.retain_unscanned(previous, &project, include_others);
                }
                if include_others {
                    need_sessions = false;
                }
                // Send the catalog once per discovery. A frame carries only the
                // selected workspace, independent of the number of other projects.
                writeln!(
                    output,
                    "{}",
                    json!({"type":"sessions","sessions":next.sessions,
                    "saved":next.saved,"watching":next.watching})
                )?;
                output.flush()?;
                if target.is_none() {
                    next_frame = Instant::now()
                }
                catalog = Some(next);
            }
            // Requests from a previous selection (including A→B→A) may complete late.
            Message::Frame(epoch, result) if epoch == generation && !paused => {
                fetching = false;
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
                        && (!matches!(root.as_str(), "" | "waiting") || c.local_error);
                let data = result.ok().flatten().unwrap_or(Value::Null);
                cursor = Cursor::from_frame(&data);
                recheck = Instant::now() + Duration::from_secs(6);
                let live = if matches!(root.as_str(), "" | "waiting")
                    && !data.is_null()
                    && data["saved"] != true
                {
                    json!({"root":data["root"],"objective":data["objective"],
                        "selector":target.as_ref().map(|t|&t.selector)})
                } else {
                    Value::Null
                };
                let mut message = json!({"type":"state","root":root,"project":project_name(&project),
                    "observedProject":target.as_ref().map(|t|project_name(&t.project)),
                    "unavailable":unavailable,"live":live});
                message["data"] = data;
                let frame = message.to_string();
                if frame != last {
                    writeln!(output, "{frame}")?;
                    output.flush()?;
                    last = frame;
                }
            }
            Message::Frame(..) => {}
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_an_idle_renderer_closes_the_monitor() {
        monitor(PathBuf::new(), None, std::io::empty(), std::io::sink()).unwrap();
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
                    kind: "problem".into(),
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
            kind: "note".into(),
            updated: "2026-01-02".into(),
            ..Default::default()
        };
        writers[1].append(&note, "write")?;
        let mut catalog = Catalog::default();
        catalog.discover(&library, &local);
        assert_eq!(catalog.watching.len(), 2);
        let target = catalog.initial(&local).unwrap();
        assert_eq!(target.project, latest);
        let other = &catalog.watching[1].summary["selector"];
        assert_eq!(
            catalog
                .resolve(&local, other.as_str().unwrap())
                .unwrap()
                .project,
            first
        );
        assert!(catalog.resolve(&local, "same").is_none());
        let initial = target.read(None)?.unwrap();
        assert_eq!(initial["watching"], true);
        assert_eq!(initial["objective"], "second");
        let since = Cursor::from_frame(&initial);
        assert!(target.read(since)?.is_none());
        note.revision = 2;
        note.title = "edited".into();
        writers[1].append(&note, "edit")?;
        let update = target.read(since)?.unwrap();
        assert_eq!(update["items"][0]["title"], "edited");
        assert!(!latest.join(".propolis/service.lock").exists());
        assert!(!local.exists());
        Ok(())
    }

    #[test]
    fn losing_a_service_refreshes_the_frame_without_a_new_event() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Store::open(dir.path(), false)?;
        db.append(
            &crate::Record {
                id: "r".into(),
                root: "r".into(),
                revision: 1,
                version: 1,
                kind: "problem".into(),
                title: "Conjecture".into(),
                ..Default::default()
            },
            "start",
        )?;
        let target = Target {
            project: dir.path().to_owned(),
            root: "r".into(),
            selector: "live:test:r".into(),
            source: Source::Service,
        };
        let events = db.events("r", None, 1)?;
        let live = Cursor::from_frame(&json!({"saved":false,"events":events})).unwrap();
        let fallback = target.read(Some(live))?.unwrap();
        assert_eq!(fallback["watching"], true);
        let stored = Cursor::from_frame(&fallback).unwrap();
        assert_eq!(live.sequence, stored.sequence);
        assert!(!stored.live);
        assert!(target.read(Some(stored))?.is_none());
        Ok(())
    }

    #[test]
    fn saved_picker_preserves_roots_without_retargeting_a_lost_live_session() {
        let p = Path::new("project");
        let mut catalog = Catalog::default();
        let list = vec![
            json!({"id":"old","title":"Old","updated":"2026-02-03"}),
            json!({"id":"new","title":"New","updated":"2026-02-04"}),
        ];
        catalog.add(p, true, true, &list);
        let live = catalog.resolve(p, "").unwrap();
        assert_eq!(live.root, "new");
        let mut stopped = Catalog::default();
        stopped.retain_unscanned(catalog, p, false);
        assert!(stopped.resolve(p, &live.selector).is_none());
        assert_eq!(stopped.resolve(p, "new").unwrap().source, Source::Saved);
        assert_eq!(stopped.saved[0].summary["objective"], "New");
    }

    #[test]
    fn polling_an_empty_local_project_preserves_other_picker_entries() {
        let local = Path::new("empty");
        let other = Path::new("live");
        let mut picker = Catalog::default();
        picker.add(other, false, true, &[json!({"id":"a","title":"Proof"})]);
        let selector = picker.sessions[0].target.selector.clone();
        let public = json!(picker.sessions);
        assert!(public[0].get("target").is_none());
        assert_eq!(public[0]["selector"], selector);
        let mut poll = Catalog::default();
        poll.retain_unscanned(picker, local, false);
        assert_eq!(json!(poll.sessions), public);
        assert_eq!(poll.resolve(local, &selector).unwrap().project, other);
        assert!(poll.resolve(local, "").is_none());
        // A full refresh can retire the lost session.
        let mut refresh = Catalog::default();
        refresh.retain_unscanned(poll, local, true);
        assert!(refresh.resolve(local, &selector).is_none());
        assert!(refresh.sessions.is_empty());
    }

    #[test]
    fn selectors_are_scoped_by_project_and_never_use_untrusted_paths() {
        let mut catalog = Catalog::default();
        let local = Path::new("project-a");
        let other = Path::new("project-b");
        let list = vec![
            json!({"id":"id1","title":"Squares"}),
            json!({"id":"id2","title":"Cubes"}),
        ];
        catalog.add(local, true, true, &list);
        catalog.add(other, false, true, &list);
        assert_eq!(catalog.resolve(local, "").unwrap().root, "id1");
        assert_eq!(catalog.resolve(local, "waiting").unwrap().root, "id1");
        let saved = catalog.resolve(local, "id2").unwrap();
        assert_eq!(saved.source, Source::Saved);
        assert_eq!(saved.project, local);
        let foreign = catalog.sessions[2].summary["selector"].as_str().unwrap();
        assert_eq!(catalog.resolve(local, foreign).unwrap().project, other);
        assert!(catalog.resolve(local, "../project-b").is_none());
        let mut offline = Catalog::default();
        offline.add(local, true, false, &list);
        assert!(offline.resolve(local, foreign).is_none());
        assert!(offline.resolve(local, "waiting").is_none());
        assert_eq!(offline.resolve(local, "").unwrap().source, Source::Saved);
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
