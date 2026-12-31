//! Shared workspace monitor. Only catalog selectors can name a project.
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
    #[cfg(unix)]
    {
        anyhow::ensure!(capture.is_none(), "Offscreen capture requires Windows x64.");
        browser::launch(project, library, selection)
    }
    #[cfg(not(any(unix, all(windows, target_arch = "x86_64"))))]
    {
        let _ = (project, library, capture, selection);
        anyhow::bail!("Propolis Desktop requires Windows x64 and Microsoft Edge WebView2.");
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
use bridge::monitor;

mod bridge;
#[cfg(any(unix, test))]
mod browser;

const UI: &[(&str, &[u8])] = &[
    ("ui/index.html", include_bytes!("ui/index.html")),
    ("ui/mark.svg", include_bytes!("ui/mark.svg")),
    ("ui/style.css", include_bytes!("ui/style.css")),
    ("ui/controls.js", include_bytes!("ui/controls.js")),
    ("ui/app.js", include_bytes!("ui/app.js")),
    ("ui/graph.js", include_bytes!("ui/graph.js")),
    ("ui/reader.js", include_bytes!("ui/reader.js")),
    ("ui/sessions.js", include_bytes!("ui/sessions.js")),
    ("ui/organization.js", include_bytes!("ui/organization.js")),
    ("ui/map.js", include_bytes!("ui/map.js")),
    ("ui/proof.js", include_bytes!("ui/proof.js")),
    ("ui/viewport.js", include_bytes!("ui/viewport.js")),
    ("ui/content.js", include_bytes!("ui/content.js")),
    ("ui/typeset.js", include_bytes!("ui/typeset.js")),
    ("ui/panels.js", include_bytes!("ui/panels.js")),
    ("ui/third-party.txt", include_bytes!("ui/third-party.txt")),
    ("ui/browser.js", include_bytes!("ui/browser.js")),
];
