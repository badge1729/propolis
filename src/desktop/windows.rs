//! Bundle the existing WebView2 renderer and WinForms host with the Rust executable.
use super::monitor;
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const FILES: &[(&str, &[u8])] = &[
    ("Propolis.cs", include_bytes!("Propolis.cs")),
    ("Propolis.ico", include_bytes!("Propolis.ico")),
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
    ("ui/index.html", include_bytes!("../ui/index.html")),
    ("ui/mark.svg", include_bytes!("../ui/mark.svg")),
    ("ui/style.css", include_bytes!("../ui/style.css")),
    ("ui/controls.js", include_bytes!("../ui/controls.js")),
    ("ui/app.js", include_bytes!("../ui/app.js")),
    ("ui/graph.js", include_bytes!("../ui/graph.js")),
    (
        "ui/organization.js",
        include_bytes!("../ui/organization.js"),
    ),
    ("ui/map.js", include_bytes!("../ui/map.js")),
    ("ui/viewport.js", include_bytes!("../ui/viewport.js")),
    ("ui/content.js", include_bytes!("../ui/content.js")),
    ("ui/panels.js", include_bytes!("../ui/panels.js")),
    (
        "ui/third-party.txt",
        include_bytes!("../ui/third-party.txt"),
    ),
];

fn checksum(dir: &Path) -> Result<String> {
    Ok(crate::digest(fs::read(dir.join("Propolis.exe"))?))
}

fn current(dir: &Path) -> bool {
    dir.is_dir()
        && checksum(dir).is_ok_and(|digest| {
            fs::read_to_string(dir.join("checksum")).is_ok_and(|s| s == digest)
                && FILES.iter().all(|(name, contents)| {
                    fs::read(dir.join(name)).is_ok_and(|bytes| bytes.as_slice() == *contents)
                })
        })
}

fn build_host() -> Result<PathBuf> {
    ensure!(
        cfg!(target_arch = "x86_64"),
        "The Propolis desktop host requires Windows x64."
    );
    let cache = PathBuf::from(env::var_os("LOCALAPPDATA").context("Missing LOCALAPPDATA")?)
        .join("Propolis Workspace")
        .join("Desktop");
    build_host_in(&cache)
}

fn build_host_in(cache: &Path) -> Result<PathBuf> {
    let mut hash = Sha256::new();
    for (name, bytes) in FILES {
        hash.update(name);
        hash.update(Sha256::digest(bytes));
    }
    let key = hex::encode(hash.finalize());
    let mut dir = cache.join(&key);
    // Rebuild next to a damaged cache. Never overwrite a host or DLL which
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
    let stage = tempfile::Builder::new()
        .prefix("build-")
        .tempdir_in(cache)?;
    fs::create_dir(stage.path().join("ui"))?;
    for (name, contents) in FILES {
        fs::write(stage.path().join(name), contents)?;
    }
    let csc = PathBuf::from(env::var_os("SystemRoot").context("Missing SystemRoot")?)
        .join("Microsoft.NET/Framework64/v4.0.30319/csc.exe");
    let output = Command::new(csc)
        .current_dir(stage.path())
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .args([
            "/nologo",
            "/target:winexe",
            "/platform:x64",
            "/optimize+",
            "/out:Propolis.exe",
            "/win32icon:Propolis.ico",
            "/reference:System.Drawing.dll",
            "/reference:System.Windows.Forms.dll",
            "/reference:Microsoft.Web.WebView2.Core.dll",
            "/reference:Microsoft.Web.WebView2.WinForms.dll",
            "Propolis.cs",
        ])
        .output()
        .context("Could not run the .NET Framework C# compiler")?;
    if !output.status.success() {
        bail!(
            "Could not build Propolis Desktop. {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    fs::write(stage.path().join("checksum"), checksum(stage.path())?)?;
    // Publish a complete host in one rename. Another launcher may have won.
    if let Err(error) = fs::rename(stage.path(), &dir)
        && !current(&dir)
    {
        return Err(error)
            .with_context(|| format!("Cannot publish desktop cache at {}", dir.display()));
    }
    Ok(dir)
}

#[cfg(all(test, target_arch = "x86_64"))]
#[test]
fn desktop_host_compiles_and_preserves_in_use_caches() -> Result<()> {
    let cache = tempfile::tempdir()?;
    let original = build_host_in(cache.path())?;
    assert!(current(&original));
    assert_eq!(build_host_in(cache.path())?, original);

    let asset = original.join("ui/index.html");
    fs::write(&asset, "damaged")?;
    let rebuilt = build_host_in(cache.path())?;
    assert_ne!(rebuilt, original);
    assert!(current(&rebuilt));
    assert_eq!(fs::read_to_string(asset)?, "damaged");
    Ok(())
}

pub(super) fn launch(project: &Path, library: Option<&Path>, capture: Option<&Path>) -> Result<()> {
    let project = crate::transport::project_path(project)?;
    let library = library.map(crate::transport::project_path).transpose()?;
    let dir = build_host()?;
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
    let output = child.stdin.take().expect("piped stdin");
    let result = monitor(project, library, input, output);
    let status = child.wait()?;
    ensure!(status.success(), "Propolis Desktop exited with {status}");
    result
}
