//! Read-only WebView2 monitor. Only catalog selectors can name a project.
use anyhow::Result;
use std::path::Path;

#[cfg(all(windows, target_arch = "x86_64"))]
mod instance;
#[cfg(all(windows, target_arch = "x86_64"))]
mod windows;
#[cfg(all(windows, target_arch = "x86_64"))]
pub use instance::{agent_opened, set_auto};

#[cfg(all(windows, target_arch = "x86_64"))]
pub fn open_automatic(project: &Path, root: Option<uuid::Uuid>) -> Result<()> {
    if instance::allowed()? {
        windows::launch(project, None, None, (true, root), true)?;
    }
    Ok(())
}

pub fn launch(project: &Path, capture: Option<&Path>) -> Result<()> {
    watch(project, None, capture)
}

/// Follow committed changes without starting or taking over a project service.
pub fn watch(project: &Path, library: Option<&Path>, capture: Option<&Path>) -> Result<()> {
    watch_selected(project, library, capture, (false, None))
}

/// Explicit selections must never resolve to a different investigation.
pub fn watch_selected(
    project: &Path,
    library: Option<&Path>,
    capture: Option<&Path>,
    selection: (bool, Option<uuid::Uuid>),
) -> Result<()> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        windows::launch(project, library, capture, selection, false)
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = (project, library, capture, selection);
        anyhow::bail!("Propolis Desktop requires Windows x64 and Microsoft Edge WebView2.");
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
use bridge::monitor;

#[cfg(any(all(windows, target_arch = "x86_64"), test))]
mod bridge;
