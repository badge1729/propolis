//! Normal requests never install skills or update the client.
use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Write},
    path::Path,
};

mod update;
pub use update::update;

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

// The installed skill delegates version-specific instructions to the active
// executable's guide. Migrate only existing official copies on update.
pub(super) fn refresh(home: &Path) -> Value {
    let mut report = json!({});
    for (client, folder) in [("codex", ".agents"), ("claude", ".claude")] {
        let dir = home.join(folder).join("skills/propolis");
        let path = dir.join("SKILL.md");
        match path.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => report[client] = json!({"error":e.to_string()}),
            Ok(meta) if !meta.is_file() => report[client] = json!("skipped"),
            Ok(_) => {
                report[client] = match skill(&dir) {
                    Ok(v) if v["installed"] == true => json!("refreshed"),
                    Ok(_) => json!("current"),
                    Err(e) => json!({"skipped":e.to_string()}),
                }
            }
        }
    }
    report
}

fn skill(dir: &Path) -> Result<Value> {
    let text = include_str!("../skills/propolis/SKILL.md").replace("\r\n", "\n");
    let path = dir.join("SKILL.md");
    let name = serde_json::to_value(&path)?;
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(text.as_bytes())?;
    let installed = match file.persist_noclobber(&path) {
        Ok(_) => true,
        Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
            ensure!(
                path.metadata()?.is_file(),
                "Expected a regular file at {}.",
                path.display()
            );
            let previous = fs::read_to_string(&path)?.replace("\r\n", "\n");
            if previous == text {
                return Ok(json!({"skill":name,"installed":false}));
            }
            // Reading through a symlink then persisting would silently break
            // a user-managed link, even if it points to an official guide.
            ensure!(
                path.symlink_metadata()?.is_file(),
                "Update the linked skill at {} separately.",
                path.display()
            );
            // Only replace known, unedited copies of earlier guides.
            ensure!(
                matches!(
                    hex::encode(Sha256::digest(previous.as_bytes())).as_str(),
                    "998382696019e053bf43db14f4d31bee9021266124992ecd7f9ab5810769da47"
                        | "880b1b350a79a9d488317ec1a8333a863a76eede1cc9a9673a4e0a4853ecea56"
                        | "3fdd6d645d050bc632433c3cd36e07fff6472c4d91efa0c4b672a6559fcaedc6"
                        | "bf3a77f691e20d64a0c54593652f2f91c0c4576835569c62b9872e31dcfc3069"
                        | "3eaada8a3c230770ab7873adaa534977fe223495bfe6337c70e7a3bf26f8070f"
                        | "afee2ba16a08458294e39ecc4fc188df8acffcbdf9f7e3257630360cf3cfb966"
                        | "007523fab3bbd27c4f7e2874b990207bd6f2d48ab7b9edadc0f8c678b8d0e69b"
                        | "9e9e52477c6a18756e457dd3362f32ccedf2faefbc81d693fcbe99313a0846d6"
                        | "5b9b7398b59f89a477bcc5f08894b19e1492d8c6c214710069876c0289b4ceec"
                ),
                "{} already contains a different skill. Review it before replacing it.",
                path.display()
            );
            e.file.persist(&path)?;
            true
        }
        Err(e) => return Err(e.error.into()),
    };
    Ok(
        json!({"skill":name, "installed":installed,"hint":"Start a new agent session and ask it to use Propolis."}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_only_updates_existing_unmodified_skills() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let codex = home.join(".agents/skills/propolis");
        let claude = home.join(".claude/skills/propolis");
        fs::create_dir_all(&codex)?;
        fs::write(
            codex.join("SKILL.md"),
            include_str!("../tests/fixtures/skill-v0.4.0.md"),
        )?;
        assert_eq!(refresh(home), json!({"codex":"refreshed"}));
        assert!(!claude.exists());
        fs::create_dir_all(&claude)?;
        fs::write(claude.join("SKILL.md"), "personal")?;
        let result = refresh(home);
        assert_eq!(result["codex"], "current");
        assert!(result["claude"]["skipped"].is_string());
        assert_eq!(fs::read_to_string(claude.join("SKILL.md"))?, "personal");
        Ok(())
    }

    #[test]
    fn repeated_setup_keeps_existing_skills() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("skills/propolis");
        assert_eq!(skill(&dir)?["installed"], true);
        assert_eq!(skill(&dir)?["installed"], false);
        let path = dir.join("SKILL.md");
        let current = fs::read_to_string(&path)?;
        let previous = include_str!("../tests/fixtures/skill-v0.4.0.md").replace("\r\n", "\n");
        #[cfg(unix)]
        {
            let linked = tmp.path().join("managed");
            fs::create_dir(&linked)?;
            std::os::unix::fs::symlink(&path, linked.join("SKILL.md"))?;
            assert_eq!(skill(&linked)?["installed"], false);
            fs::write(&path, &previous)?;
            assert!(skill(&linked).is_err());
            assert_eq!(fs::read_link(linked.join("SKILL.md"))?, path);
        }
        fs::write(&path, previous.replace('\n', "\r\n"))?;
        assert_eq!(skill(&dir)?["installed"], true);
        assert_eq!(fs::read_to_string(&path)?, current);
        let windows = current.replace('\n', "\r\n");
        fs::write(&path, windows)?;
        assert_eq!(skill(&dir)?["installed"], false);
        fs::write(&path, "Personal changes")?;
        assert!(skill(&dir).is_err());
        assert_eq!(fs::read_to_string(path)?, "Personal changes");
        Ok(())
    }
}
