//! Each owner registers independently. A damaged recent-project list must
//! neither block a project from opening nor hide a busy owner from updates.
use super::{
    Endpoint, WORKSPACE_API, exchange, leased, locked, publish, read_json, registry, session_dir,
};
use crate::store::{SessionRoot, Store};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, File},
    path::{Path, PathBuf},
    time::Duration,
};

const RECENT: usize = 24;
const MAX_INDEX: usize = 4 * 1024 * 1024;

fn installation(exe: &Path) -> String {
    // The executable itself changes on upgrade. Its directory stays put.
    #[cfg(windows)]
    if let (Some(parent), Some(name)) = (exe.parent(), exe.file_name()) {
        return crate::digest(format!(
            "{}/{}",
            super::project_key(parent),
            name.to_string_lossy().to_lowercase()
        ));
    }
    crate::digest(exe.as_os_str().as_encoded_bytes())
}

pub(crate) fn catalog(exe: &Path) -> Result<PathBuf> {
    #[cfg(windows)]
    let dir = if env::var_os("PROPOLIS_WORKSPACE_SESSION_DIR").is_none() {
        super::isolated::catalog(exe).or_else(|_| session_dir())?
    } else {
        session_dir()?
    };
    #[cfg(unix)]
    let dir = session_dir()?;
    let key = installation(exe);
    Ok(dir.join(format!("{key}.projects")))
}

fn paths(index: &Path) -> Result<Vec<PathBuf>> {
    if !index.try_exists()? {
        return Ok(vec![]);
    }
    let paths: Vec<PathBuf> = read_json(index, MAX_INDEX)?;
    ensure!(
        paths.iter().all(|p| p.is_absolute()),
        "Invalid project index"
    );
    Ok(paths)
}

fn gate(index: &Path, extension: &str) -> Result<File> {
    Ok(File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(index.with_extension(extension))?)
}

// The registry gate closes only for a local drain. The executable is the one
// resource shared by all hosts, even when their session directories differ.
// A read handle suffices, including for read-only installations.
pub(super) struct Admission {
    _startup: File,
    image: File,
}

impl Admission {
    pub(super) fn published(self) -> File {
        self.image
    }
}

pub(super) fn starting(exe: &Path) -> Result<Admission> {
    let startup = gate(&catalog(exe)?, "lock")?;
    let image = File::open(exe).context("Opening the Propolis executable for startup")?;
    fs2::FileExt::try_lock_shared(&startup)
        .and_then(|()| fs2::FileExt::try_lock_shared(&image))
        .context("An update is in progress. Retry with the updated executable")?;
    Ok(Admission {
        _startup: startup,
        image,
    })
}

// The project lock protects the registration through removal. A restart
// replaces a crashed owner's stale hint. Only the project lease proves life.
pub(super) fn register(exe: &Path, project: &Path) -> Result<tempfile::TempPath> {
    let path = catalog(exe)?.with_extension(format!("{}.live", super::project_key(project)));
    publish(&path, &serde_json::to_vec(project)?)?;
    Ok(tempfile::TempPath::try_from_path(path)?)
}

fn registrations(index: &Path, updating: bool) -> Result<Vec<PathBuf>> {
    let prefix = format!("{}.", index.file_stem().unwrap().to_string_lossy());
    let mut projects = vec![];
    for entry in fs::read_dir(index.parent().unwrap())? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(&prefix) || !name.ends_with(".live") || !entry.file_type()?.is_file() {
            continue;
        }
        let hint = entry.path();
        let read = || -> Result<PathBuf> {
            let project: PathBuf = read_json(&hint, 128 * 1024)?;
            ensure!(project.is_absolute(), "Invalid owner registration");
            Ok(project)
        };
        match read() {
            Ok(project) if locked(&project.join(".propolis/service.lock")).unwrap_or(true) => {
                projects.push(project);
            }
            Ok(_) if updating => {
                let _ = fs::remove_file(hint);
            }
            Err(e) if updating && hint.try_exists()? => return Err(e),
            _ => {}
        }
    }
    Ok(projects)
}

/// Advisory history belongs to the attaching installation, including when
/// another compatible installation started this project's service.
pub(crate) fn remember(exe: &Path, project: &Path) -> Result<()> {
    let index = catalog(exe)?;
    let guard = gate(&index, "recent.lock")?;
    // Recording history is advisory. A suspended writer must not hold a
    // completed workspace request or a newly published service indefinitely.
    super::lock_for(&guard, Duration::from_millis(200))?;
    let mut list = paths(&index).unwrap_or_default();
    if list.first().is_some_and(|p| p == project) {
        return Ok(());
    }
    // recent_projects resolves aliases and missing paths when displaying
    // history. Avoid visiting every old project on an agent's first edit.
    list.retain(|p| p != project);
    list.insert(0, project.into());
    // Retain attachments to other installations while they remain live.
    let mut count = 0;
    list.retain(|p| {
        count += 1;
        count <= RECENT || locked(&p.join(".propolis/service.lock")).unwrap_or(true)
    });
    let data = serde_json::to_vec(&list)?;
    ensure!(data.len() <= MAX_INDEX, "Too many active projects");
    publish(&index, &data)
}

pub fn recent_projects() -> Result<Vec<PathBuf>> {
    let index = catalog(&env::current_exe()?)?;
    let mut projects = paths(&index).unwrap_or_default();
    projects.extend(registrations(&index, false)?);
    let mut keys = std::collections::HashSet::new();
    projects.retain(|p| {
        Store::database_exists(p).unwrap_or(false) && keys.insert(super::project_key(p))
    });
    Ok(projects)
}

fn owner(project: &Path) -> Result<Option<(Endpoint, PathBuf)>> {
    leased(&registry(project, false)?, project)
}

pub fn live_projects() -> Result<Vec<PathBuf>> {
    let mut projects = recent_projects()?;
    projects.retain(|p| super::service_running(p).unwrap_or(false));
    Ok(projects)
}

/// The CLI and desktop resolve the same lease and read the same committed
/// summaries. Neither a scan nor a saved-project lookup wakes a service.
#[derive(serde::Serialize)]
pub(crate) struct Session {
    project: PathBuf,
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    automatic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub investigations: Option<Vec<SessionRoot>>,
}

#[derive(Default)]
pub(crate) struct Inventory {
    saved: std::collections::HashMap<PathBuf, Vec<SessionRoot>>,
}

impl Inventory {
    pub fn inspect(&mut self, project: &Path, include_recent: bool) -> Option<Session> {
        let active = owner(project);
        if !include_recent && matches!(active, Ok(None)) {
            return None;
        }
        let mut row = Session {
            project: project.to_owned(),
            status: "saved",
            version: None,
            automatic: None,
            error: None,
            investigations: None,
        };
        match active {
            Ok(Some((e, _))) => {
                row.status = if e.api == WORKSPACE_API {
                    "running"
                } else {
                    "incompatible"
                };
                row.version = e.version;
                row.automatic = Some(e.auto);
            }
            Ok(None) => {
                if let Some(saved) = self.saved.get(project) {
                    row.investigations = Some(saved.clone());
                    return Some(row);
                }
            }
            Err(e) => {
                row.status = "unavailable";
                row.error = Some(e.to_string());
            }
        }
        self.saved.remove(project);
        match Store::observed_roots(project) {
            Ok(mut roots) => {
                roots.sort_by(|a, b| b.updated.cmp(&a.updated));
                if row.status == "saved" {
                    self.saved.insert(project.to_owned(), roots.clone());
                }
                row.investigations = Some(roots);
            }
            Err(e) => row.error = Some(e.to_string()),
        }
        Some(row)
    }
}

pub fn sessions(include_recent: bool) -> Result<Value> {
    let mut index = Inventory::default();
    let rows: Vec<_> = recent_projects()?
        .iter()
        .filter_map(|p| index.inspect(p, include_recent))
        .collect();
    Ok(json!({"executable":serde_json::to_value(env::current_exe()?)?,"sessions":rows}))
}

pub struct UpdateGuard {
    _gate: File,
    _image: Option<File>,
    restart: Restart,
}

struct Restart {
    executable: PathBuf,
    drained: Vec<PathBuf>,
}
impl Drop for Restart {
    fn drop(&mut self) {
        // Both admission locks have already been released. An unsuccessful
        // activation must not leave the earlier idle owners offline.
        for project in &self.drained {
            if let Err(error) = super::autostart(project, &self.executable, |_| {}) {
                eprintln!("Could not resume {}: {error:#}", project.display());
            }
        }
    }
}
impl UpdateGuard {
    pub fn activated(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.restart.drained)
    }
}

// On Windows mandatory exclusive locks would also prevent reading the image
// for checksum verification and replacement. Lock a single byte beyond EOF
// inside the whole-file range held by every shared fs2 lease.
fn exclusive_image(file: &File) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::LockFile;
        // SAFETY: the file owns a valid handle throughout this synchronous
        // call. Closing it releases this byte-range lock.
        if unsafe { LockFile(file.as_raw_handle(), 0, 0x4000_0000, 1, 0) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(unix)]
    fs2::FileExt::try_lock_exclusive(file)
}

pub(super) fn update_service(inbox: &Path, action: &str) -> Result<()> {
    let response = exchange(
        inbox,
        json!({"update":action}),
        Some(Duration::from_secs(10)),
        || false,
    )?;
    let expected = if action == "drain" { "stopped" } else { "idle" };
    ensure!(
        response["status"] == expected,
        "Unexpected service update response"
    );
    Ok(())
}

/// Only retire idle, automatically started services from this installation.
/// Check every owner before stopping any. Owners recheck at dispatch, so a
/// new job racing the update cannot be interrupted by it.
pub fn prepare_update(
    current: &Path,
    mut preflight: impl FnMut(&Path) -> Result<()>,
) -> Result<UpdateGuard> {
    let index = catalog(current)?;
    let guard = gate(&index, "lock")?;
    fs2::FileExt::try_lock_exclusive(&guard)
        .context("Another update or service start is in progress. Retry when it finishes")?;
    let mut targets = vec![];
    // Pre-registration services can still appear in old history. Refuse
    // to activate over their owners, without requiring a readable history.
    let active = registrations(&index, true)?;
    let history = paths(&index).unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    for (project, registered) in active
        .into_iter()
        .map(|p| (p, true))
        .chain(history.into_iter().map(|p| (p, false)))
    {
        if !seen.insert(super::project_key(&project)) {
            continue;
        }
        let (e, inbox) = match owner(&project) {
            Ok(Some(pair)) => pair,
            _ if !registered => continue,
            Ok(None) => {
                ensure!(
                    !locked(&project.join(".propolis/service.lock"))?,
                    "Cannot reach the registered owner at {}",
                    project.display()
                );
                continue;
            }
            Err(error) => {
                return Err(error).context(format!("Checking service at {}", project.display()));
            }
        };
        if e.executable
            .as_deref()
            .is_none_or(|exe| installation(exe) != installation(current))
        {
            continue;
        }
        ensure!(
            e.can_drain(),
            "Stop the foreground or incompatible service at {} with its original executable after its work finishes",
            project.display()
        );
        targets.push((project, inbox));
    }
    let mut update = UpdateGuard {
        _gate: guard,
        _image: None,
        restart: Restart {
            executable: current.to_owned(),
            drained: Vec::new(),
        },
    };
    let drained = &mut update.restart.drained;
    for action in ["check", "drain"] {
        for (project, inbox) in &targets {
            update_service(inbox, action).with_context(|| {
                format!(
                    "Unable to update while {} is in use. Already drained: {drained:?}",
                    project.display()
                )
            })?;
            if action == "check" {
                preflight(project)?;
            } else {
                drained.push(project.clone());
            }
        }
    }
    // Only the requesting registry can negotiate a graceful drain. An
    // undiscoverable owner must veto replacement without exposing its path.
    let image = File::open(current)?;
    exclusive_image(&image).with_context(|| format!(
        "Another session is using this Propolis executable. Let its work finish and stop its service from the original session directory before updating. Already drained: {drained:?}",
    ))?;
    update._image = Some(image);
    Ok(update)
}

#[test]
fn image_admission_excludes_activation_without_installation_writes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let exe = dir.path().join("propolis");
    fs::write(&exe, b"test image")?;
    let activation = File::open(&exe)?;
    let service = File::open(&exe)?;
    fs2::FileExt::try_lock_shared(&service)?;
    assert!(exclusive_image(&activation).is_err());
    drop(service);
    exclusive_image(&activation)?;
    assert!(fs2::FileExt::try_lock_shared(&File::open(&exe)?).is_err());
    assert_eq!(fs::read(&exe)?, b"test image");
    drop(activation);
    fs2::FileExt::try_lock_shared(&File::open(&exe)?)?;
    Ok(())
}
