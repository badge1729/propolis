//! Bundle the existing WebView2 renderer and WinForms host with the Rust executable.
use super::monitor;
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{BufWriter, ErrorKind, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const FILES: &[(&str, &[u8])] = &[
    (
        "Propolis.exe",
        include_bytes!(concat!(env!("OUT_DIR"), "/Propolis.exe")),
    ),
    ("LICENSE.txt", include_bytes!("webview2/LICENSE.txt")),
    (
        "WebView2Loader.dll",
        include_bytes!("webview2/WebView2Loader.dll"),
    ),
    (
        "Microsoft.Web.WebView2.Core.dll",
        include_bytes!("webview2/Microsoft.Web.WebView2.Core.dll"),
    ),
    (
        "Microsoft.Web.WebView2.WinForms.dll",
        include_bytes!("webview2/Microsoft.Web.WebView2.WinForms.dll"),
    ),
];

fn files() -> impl Iterator<Item = &'static (&'static str, &'static [u8])> {
    FILES.iter().chain(super::UI)
}

fn current(dir: &Path) -> bool {
    files().all(|(name, contents)| {
        crate::read_bounded(&dir.join(name), contents.len() as u64)
            .is_ok_and(|bytes| bytes.as_slice() == *contents)
    })
}

fn unpack_host(cache: &Path) -> Result<PathBuf> {
    let mut hash = Sha256::new();
    for (name, bytes) in files() {
        hash.update(name);
        hash.update(Sha256::digest(bytes));
    }
    let key = hex::encode(hash.finalize());
    let mut dir = cache.join(&key);
    // Unpack next to a damaged cache. Never overwrite a host or DLL which
    // another open window could still be using.
    let mut suffix = 1u64;
    while dir.try_exists()? {
        if current(&dir) {
            return Ok(dir);
        }
        dir = cache.join(format!("{key}-{suffix}"));
        suffix += 1;
    }
    fs::create_dir_all(cache)?;
    let stage = tempfile::tempdir_in(cache)?;
    fs::create_dir(stage.path().join("ui"))?;
    for (name, contents) in files() {
        fs::write(stage.path().join(name), contents)?;
    }
    // Publish a complete host in one rename. Another launcher may have won.
    if let Err(error) = crate::publish_directory(stage.path(), &dir)
        && !current(&dir)
    {
        return Err(error)
            .with_context(|| format!("Cannot publish desktop cache at {}", dir.display()));
    }
    Ok(dir)
}

#[cfg(test)]
#[test]
fn desktop_unpacks_an_embedded_executable_and_preserves_in_use_caches() -> Result<()> {
    let cache = tempfile::tempdir()?;
    let original = unpack_host(cache.path())?;
    assert!(current(&original));
    assert_eq!(unpack_host(cache.path())?, original);
    assert!(fs::read(original.join("Propolis.exe"))?.starts_with(b"MZ"));
    assert!(!original.join("Propolis.cs").exists());

    for name in ["Propolis.exe", "ui/index.html"] {
        let active = unpack_host(cache.path())?;
        let asset = active.join(name);
        fs::write(&asset, "damaged")?;
        let restored = unpack_host(cache.path())?;
        assert_ne!(restored, active);
        assert!(current(&restored));
        assert_eq!(fs::read_to_string(asset)?, "damaged");
    }
    Ok(())
}

pub(super) fn launch(
    project: &Path,
    library: Option<&Path>,
    capture: Option<&Path>,
    selection: (bool, Option<uuid::Uuid>),
    automatic: bool,
) -> Result<()> {
    let project = crate::transport::project_path(project)?;
    let library = library.map(crate::transport::project_path).transpose()?;
    // Offscreen previews are independent of the interactive window.
    let viewer = if capture.is_none() {
        let instance = super::instance::Instance::current()?;
        let Some(lease) = instance.claim(automatic)? else {
            if !automatic {
                let request = super::bridge::Activation {
                    project: (selection.0 || selection.1.is_some() || library.is_some())
                        .then_some(project),
                    explicit: selection.0,
                    library,
                    root: selection.1,
                };
                crate::transport::publish(&instance.activate, &serde_json::to_vec(&request)?)?;
            }
            return Ok(());
        };
        Some((lease, instance.activate))
    } else {
        None
    };
    let cache = PathBuf::from(env::var_os("LOCALAPPDATA").context("Missing LOCALAPPDATA")?)
        .join("Propolis Workspace")
        .join("Desktop");
    let dir = unpack_host(&cache)?;
    let mut command = Command::new(dir.join("Propolis.exe"));
    command.current_dir(&dir).arg(dir.join("ui"));
    if let Some(path) = capture {
        command.arg("--capture").arg(std::path::absolute(path)?);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .context("Could not start Propolis Desktop")?;
    let input = child.stdout.take().expect("piped stdout");
    let mut output = BufWriter::new(child.stdin.take().expect("piped stdin"));
    let result = monitor(
        project,
        library,
        selection,
        viewer.as_ref().map(|(_, path)| path.as_path()),
        input,
        move |message| {
            // Closing the window can overtake the final frame. The reader
            // reports EOF and the child's exit status still reports failures.
            match writeln!(output, "{message}").and_then(|()| output.flush()) {
                Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(()),
                result => result,
            }
        },
    );
    let status = child.wait()?;
    ensure!(status.success(), "Propolis Desktop exited with {status}");
    result
}
