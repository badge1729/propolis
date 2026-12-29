//! Normal requests never install skills or update the client.
use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    path::Path,
    process::Command,
};

#[derive(Clone, Copy, ValueEnum)]
pub enum Tool {
    /// Install the Propolis skill in ~/.agents/skills.
    Codex,
    /// Install the Propolis skill in ~/.claude/skills.
    Claude,
    /// Prepare the Lean toolchain selected by this project.
    Lean,
}

pub fn install(tool: Tool, project: &Path) -> Result<Value> {
    let folder = match tool {
        Tool::Codex => ".agents",
        Tool::Claude => ".claude",
        Tool::Lean => return propolis::lean::setup(project),
    };
    let home = env::home_dir().context("Cannot find the current user's home directory")?;
    skill(&home.join(folder).join("skills/propolis"))
}

fn skill(dir: &Path) -> Result<Value> {
    const SKILL: &[u8] = include_bytes!("../skills/propolis/SKILL.md");
    let path = dir.join("SKILL.md");
    let name = serde_json::to_value(&path)?;
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(SKILL)?;
    let installed = match file.persist_noclobber(&path) {
        Ok(_) => true,
        Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
            ensure!(
                fs::read(&path)? == SKILL,
                "{} already contains a different skill. Review it before replacing it.",
                path.display()
            );
            false
        }
        Err(e) => return Err(e.error.into()),
    };
    Ok(
        json!({"skill":name, "installed":installed,"hint":"Start a new agent session and ask it to use Propolis."}),
    )
}

pub fn update(version: Option<String>) -> Result<Value> {
    let current = env::current_exe()?;
    let dir = current.parent().context("Missing executable directory")?;
    let name = format!("propolis{}", env::consts::EXE_SUFFIX);
    ensure!(
        current.file_name() == Some(name.as_ref()),
        "Rename the downloaded file to {name} or use the release installer before updating."
    );
    let path = serde_json::to_value(&current)?;
    let result = installer()
        .env("PROPOLIS_INSTALL_DIR", dir)
        .env("PROPOLIS_VERSION", version.as_deref().unwrap_or("latest"))
        .output()
        .context("Launching the Propolis installer")?;
    ensure!(
        result.status.success(),
        "Update failed: {}",
        String::from_utf8_lossy(&result.stderr)
            .lines()
            .find(|s| !s.trim().is_empty())
            .unwrap_or("Installer exited without a diagnostic")
    );
    Ok(
        json!({"executable":path, "hint":"New clients use this version. Existing services keep their version until restarted."}),
    )
}

// Use the same checksum-verifying scripts as the first download.
// Pass user input as data, separate from the script itself.
fn installer() -> Command {
    #[cfg(windows)]
    let (program, args) = (
        "powershell.exe",
        [
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("../scripts/install.ps1"),
        ],
    );
    #[cfg(not(windows))]
    let (program, args) = ("sh", ["-c", include_str!("../scripts/install.sh")]);
    let mut command = Command::new(program);
    command.args(args);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_setup_keeps_existing_skills() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("skills/propolis");
        assert_eq!(skill(&dir)?["installed"], true);
        assert_eq!(skill(&dir)?["installed"], false);
        let path = dir.join("SKILL.md");
        fs::write(&path, "Personal changes")?;
        assert!(skill(&dir).is_err());
        assert_eq!(fs::read_to_string(path)?, "Personal changes");
        Ok(())
    }
}
