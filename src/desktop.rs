//! A read-only adapter for the original WebView2 message protocol.
//! Only opaque selectors from our own catalog can become snapshot requests.
use anyhow::Result;
use std::path::Path;

#[cfg(all(windows, target_arch = "x86_64"))]
mod windows;

pub fn launch(project: &Path, capture: Option<&Path>) -> Result<()> {
    watch(project, None, capture)
}

/// Follow committed changes without starting or taking over a project service.
pub fn watch(project: &Path, library: Option<&Path>, capture: Option<&Path>) -> Result<()> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        windows::launch(project, library, capture)
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = (project, library, capture);
        anyhow::bail!("Propolis Desktop requires Windows x64 and Microsoft Edge WebView2.");
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
use bridge::monitor;

#[cfg(any(all(windows, target_arch = "x86_64"), test))]
mod bridge;
