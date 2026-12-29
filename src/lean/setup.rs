//! A single opt-in installation path. Normal checks reuse an existing compiler.
use super::{
    process::{Deadline, capture},
    project::{check_version, toolchain},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    env::{
        self,
        consts::{ARCH, EXE_SUFFIX, OS},
    },
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

// Published asset digests for https://github.com/leanprover/elan/releases/tag/v4.5.0
fn archive() -> Result<(&'static str, &'static str)> {
    Ok(match (OS, ARCH) {
        ("linux", "x86_64") => (
            "elan-x86_64-unknown-linux-gnu.tar.gz",
            "797beeb1244d07a6887942f85b32b5c03339c5a69adbb24ffa6ca747eb6bd5e4",
        ),
        ("linux", "aarch64") => (
            "elan-aarch64-unknown-linux-gnu.tar.gz",
            "bcbd317af7c5b6a14c55cbaa601045f4bd2513ec36ae38cc0764bd894e270695",
        ),
        ("macos", "x86_64") => (
            "elan-x86_64-apple-darwin.tar.gz",
            "bc2d0b6e303237480fe03080469f758748775a3f84d84c979e6ecce0517f425e",
        ),
        ("macos", "aarch64") => (
            "elan-aarch64-apple-darwin.tar.gz",
            "168e74a381e01c4d6d322f04dc72ab08fec416cbfb3aaa7805f209231f61acf6",
        ),
        ("windows", "x86_64") => (
            "elan-x86_64-pc-windows-msvc.zip",
            "299606d5465efeb44be5601366c4867e668ca0bad96cf3d4e25654f8e271853c",
        ),
        _ => bail!("Install Elan for {OS}/{ARCH} and retry"),
    })
}

fn install_elan(deadline: &Deadline) -> Result<()> {
    let (name, sha256) = archive()?;
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let mut download = Command::new("curl");
    download
        .current_dir(dir)
        .args([
            "-q",
            "-fsSL",
            "--proto",
            "=https",
            "--max-filesize",
            "8388608",
            "-o",
            name,
        ])
        .arg(format!(
            "https://github.com/leanprover/elan/releases/download/v4.5.0/{name}"
        ));
    capture(download, deadline).context("Downloading Elan with curl")?;
    ensure!(
        crate::digest(fs::read(dir.join(name))?) == sha256,
        "Elan checksum mismatch"
    );
    let mut extract = Command::new("tar");
    extract.current_dir(dir).args(["-xf", name]);
    capture(extract, deadline).context("Extracting Elan with tar")?;
    let mut installer = Command::new(dir.join(format!("elan-init{EXE_SUFFIX}")));
    installer
        .current_dir(dir)
        .args(["-y", "--no-modify-path", "--default-toolchain", "none"]);
    capture(installer, deadline).context("Installing Elan")?;
    Ok(())
}

fn elan_bin() -> Option<PathBuf> {
    let home = env::var_os("ELAN_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|p| p.join(".elan")))?;
    Some(home.join("bin"))
}

fn locate(directories: impl Iterator<Item = PathBuf>) -> Option<(PathBuf, bool)> {
    for dir in directories.filter(|d| d.is_absolute()) {
        for name in ["elan", "lean"] {
            let path = dir.join(format!("{name}{EXE_SUFFIX}"));
            if path.is_file() {
                return Some((path, name == "elan"));
            }
        }
    }
    None
}

pub(super) fn command(pin: &str, install: bool) -> Result<Command> {
    // A long-running service may predate setup. Recheck Elan's bin directory
    // without relying on the service's inherited PATH being updated.
    let path = env::var_os("PATH").unwrap_or_default();
    let (program, elan) = locate(env::split_paths(&path).chain(elan_bin()))
        .context("Lean is missing. Run `propolis setup lean` in the project")?;
    let mut cmd = Command::new(program);
    if elan {
        cmd.arg("run");
        if install {
            cmd.arg("--install");
        }
        cmd.args([pin, "lean"]);
    }
    Ok(cmd)
}

/// Prepare only the selected toolchain. Keep the user's default and PATH intact.
///
/// # Errors
///
/// Fails on invalid pins, missing prerequisites, installation or verification errors.
pub fn setup(project: &Path) -> Result<Value> {
    ensure!(project.is_dir(), "Choose an existing project directory");
    let pin = toolchain(project)?;
    let deadline = Deadline {
        cancel: &AtomicBool::new(false),
        end: Instant::now() + Duration::from_secs(3600),
    };
    if command(&pin, true).is_err() {
        install_elan(&deadline)?;
    }
    let mut cmd = command(&pin, true)?;
    cmd.current_dir(project)
        .env("ELAN_TOOLCHAIN", &pin)
        .arg("--version");
    let output = capture(cmd, &deadline).with_context(|| format!("Preparing {pin}"))?;
    let version = output
        .split_once("Lean (version ")
        .and_then(|(_, tail)| tail.split([',', ')']).next())
        .context("Unexpected Lean version output")?;
    check_version(&pin, version)?;
    Ok(json!({"toolchain":pin,"leanVersion":version}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxies_and_direct_compilers_follow_search_order() -> Result<()> {
        let direct = tempfile::tempdir()?;
        let home = tempfile::tempdir()?;
        let lean = direct.path().join(format!("lean{EXE_SUFFIX}"));
        let elan = home.path().join(format!("elan{EXE_SUFFIX}"));
        let locate_first =
            || locate([direct.path().to_owned(), home.path().to_owned()].into_iter());
        assert!(locate_first().is_none());
        fs::write(&elan, "")?;
        assert_eq!(locate_first(), Some((elan, true)));
        fs::write(&lean, "")?;
        assert_eq!(locate_first(), Some((lean, false)));
        Ok(())
    }

    #[test]
    fn refuses_options_in_toolchain_file_before_running_anything() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("lean-toolchain"), "--help")?;
        assert!(
            setup(dir.path())
                .unwrap_err()
                .to_string()
                .contains("Invalid lean-toolchain")
        );
        Ok(())
    }
}
