//! Only certified outputs and the selected manuscript enter a package.
mod palomar;
mod paper;
use crate::{
    Kind, Record, digest, lean,
    model::{Graph, require_revision},
    process::{Deadline, Phase},
    store::Store,
};
use anyhow::{Context, Result, bail, ensure};
pub(crate) use palomar::metadata_schema;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

pub(crate) fn parent(project: &Path) -> Result<PathBuf> {
    let mut parent = project.to_path_buf();
    ensure!(
        parent.to_str().is_some(),
        "Project path must be valid UTF-8"
    );
    for part in ["dist", "propolis"] {
        parent.push(part);
        match fs::create_dir(&parent) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                ensure!(
                    fs::symlink_metadata(&parent)?.is_dir(),
                    "Expected a directory at {}",
                    parent.display()
                );
            }
            Err(e) => return Err(e).with_context(|| format!("Creating {}", parent.display())),
        }
    }

    Ok(parent)
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Request {
    paper: String,
    paper_revision: Option<i64>,
    format: Option<String>,
    #[serde(default)]
    metadata: Value,
}
pub(crate) struct Manuscript {
    document: Record,
    title: String,
    body: String,
    meta: Value,
    palomar: bool,
    pin: String,
}

impl Request {
    pub fn parse(wire: &Value) -> Result<Option<Box<Self>>> {
        if wire.get("paper").is_none() {
            ensure!(
                ["format", "metadata", "paperRevision"]
                    .iter()
                    .all(|k| wire.get(*k).is_none()),
                "Provide paper with a saved document ID"
            );
            return Ok(None);
        }
        let req: Self = serde::Deserialize::deserialize(wire)?;
        ensure!(!req.paper.trim().is_empty(), "Provide a manuscript ID");
        if req.palomar() {
            palomar::validate(&req.metadata)?;
        }
        Ok(Some(Box::new(req)))
    }
    pub fn palomar(&self) -> bool {
        self.format.as_deref() == Some("palomar")
    }
    pub fn load(&self, db: &Store, root: &str, project: &Path) -> Result<Manuscript> {
        let graph = Graph::new(db.focused(root, &self.paper)?);
        let record = graph.current(&self.paper)?;
        ensure!(
            matches!(record.kind, Kind::Document | Kind::Argument),
            "The manuscript must be a saved document"
        );
        if let Some(rev) = self.paper_revision {
            require_revision(rev, record)?;
        }
        let pin = lean::toolchain(project)?;
        if self.palomar() {
            palomar::toolchain(&pin)?;
        }
        let content = record.content.trim();
        let (title, body) = if let Some(first) = content.strip_prefix("# ") {
            first
                .split_once('\n')
                .context("Add the written proof below the manuscript title")?
        } else {
            (record.title.as_str(), content)
        };
        ensure!(
            !title.trim().is_empty() && !body.trim().is_empty(),
            "Supply a title and written proof"
        );
        Ok(Manuscript {
            document: record.clone(),
            title: title.trim().into(),
            body: body.trim().into(),
            pin,
            meta: self.metadata.clone(),
            palomar: self.palomar(),
        })
    }
}

type Files = BTreeMap<String, Vec<u8>>;
fn pretty(v: &Value) -> Result<Vec<u8>> {
    let mut b = serde_json::to_vec_pretty(v)?;
    b.push(b'\n');
    Ok(b)
}

pub(crate) struct Package {
    pub proof: &'static str,
    pub format: &'static str,
    pub comparator: &'static str,
    staged: tempfile::TempDir,
    name: String,
    files: Files,
}
fn write(dir: &Path, files: &Files) -> Result<()> {
    for (name, bytes) in files {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, bytes)?;
    }
    Ok(())
}
impl Package {
    pub fn commit(&self, project: &Path) -> Result<PathBuf> {
        let dir = parent(project)?.join(&self.name);
        if let Err(e) = fs::rename(self.staged.path(), &dir) {
            if !dir.try_exists()? {
                return Err(e).context("Publishing proof package");
            }
            let mut count = 0;
            for entry in walkdir::WalkDir::new(&dir).follow_root_links(false) {
                let entry = entry?;
                let file = entry
                    .path()
                    .strip_prefix(&dir)?
                    .to_string_lossy()
                    .replace('\\', "/");
                if entry.file_type().is_dir()
                    && (file.is_empty()
                        || self
                            .files
                            .keys()
                            .any(|k| k.starts_with(&format!("{file}/"))))
                {
                    continue;
                }
                ensure!(
                    entry.file_type().is_file()
                        && self.files.get(&file) == Some(&fs::read(entry.path())?),
                    "Existing publication changed at {}. Preserve or move it before retrying.",
                    entry.path().display()
                );
                count += 1;
            }
            ensure!(
                count == self.files.len(),
                "Existing publication is incomplete"
            );
        }
        Ok(dir)
    }
}

impl Manuscript {
    fn authors(&self) -> String {
        self.meta["authors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    }
    pub fn pin(&self) -> Value {
        json!({"id":self.document.id,"revision":self.document.revision,"sha256":digest(&self.document.content)})
    }
    pub fn check_current(&self, db: &Store, root: &str) -> Result<()> {
        let graph = Graph::new(db.focused(root, &self.document.id)?);
        require_revision(self.document.revision, graph.current(&self.document.id)?)
    }
    pub fn build(
        &self,
        project: &Path,
        source: &str,
        challenge: Option<&str>,
        export: &Value,
    ) -> Result<Package> {
        let verification = &export["verification"];
        let theorem = verification["theorem"]
            .as_str()
            .filter(|s| lean::identifier(s))
            .context("Missing theorem")?;
        ensure!(
            verification["sourceHash"] == digest(source),
            "Certified source mismatch"
        );
        let (format, proof) = if self.palomar {
            ("palomar", "Solution.lean")
        } else {
            ("paper", "Proof.lean")
        };
        let mut files = Files::new();
        files.insert(proof.into(), source.as_bytes().to_vec());
        if self.palomar {
            let challenge = challenge.context("Missing Palomar challenge")?;
            ensure!(
                verification["targetHash"] == digest(challenge),
                "Certified challenge mismatch"
            );
            palomar::files(self, challenge, source, theorem, &mut files)?;
        }
        let deadline = Deadline {
            phase: Phase::Publication,
            cancel: &AtomicBool::new(false),
            end: Instant::now() + Duration::from_secs(600),
        };
        ensure!(
            verification["toolchain"] == self.pin,
            "Certified Lean toolchain changed"
        );
        let tex = paper::render(self, theorem)?;
        let comparator = self.rebuild(project, &mut files, &deadline)?;
        files.insert(
            "Paper.pdf".into(),
            paper::compile(&tex, &self.document.updated, &deadline)?,
        );
        files.insert("paper/Paper.tex".into(), tex.into_bytes());
        files.insert(
            "paper/Paper.md".into(),
            self.document.content.as_bytes().to_vec(),
        );
        let mut readme = format!("# {}\n\n", self.title);
        if !self.authors().is_empty() {
            readme.push_str(&format!("{}\n\n", self.authors()));
        }
        if let Some(description) = self.meta["description"].as_str() {
            readme.push_str(description);
            readme.push_str("\n\n");
        }
        readme.push_str(&format!("[Read the paper](Paper.pdf) | [Written proof](paper/Paper.md) | [Lean source]({proof}) | [Verification receipt](verification/Receipt.json)\n\n## Reproduction\n\nWith Elan installed, run `lake build` from this directory. The project pins `{}`.\n\nPropolis checked `{theorem}` in `{proof}` and rebuilt the project in isolation. The verification applies to the Lean theorem. The exposition and its correspondence to the intended problem require human review.\n\n",self.pin));
        if self.palomar {
            readme.push_str(&format!("## Palomar\n\n[Challenge](Challenge.lean) and [solution](Solution.lean) are separate modules. Run `lake comparator` on Linux with Bubblewrap. Comparator at export was {comparator}. Review [attribution and disclosures](formalization.yaml) before submitting.\n\n"));
        }
        readme.push_str("## Typesetting\n\nRun `tectonic --untrusted paper/Paper.tex --outdir .` to rebuild the PDF.\n");
        files.insert("README.md".into(), readme.into_bytes());
        let hashes: BTreeMap<_, _> = files
            .iter()
            .map(|(name, data)| (name, digest(data)))
            .collect();
        let receipt = pretty(
            &json!({"format":format,"paper":self.pin(),"verification":verification,"status":export["status"],"id":export["id"],"revision":export["revision"],"root":export["root"],"lakeBuild":"passed","comparator":comparator,"sha256":hashes}),
        )?;
        let name = format!(
            "{}-{format}-{}",
            theorem.chars().take(40).collect::<String>(),
            &digest(&receipt)[..16]
        );
        files.insert("verification/Receipt.json".into(), receipt);
        let staged = tempfile::tempdir_in(parent(project)?)?;
        write(staged.path(), &files)?;
        Ok(Package {
            format,
            proof,
            name,
            files,
            staged,
            comparator,
        })
    }

    fn rebuild(
        &self,
        project: &Path,
        files: &mut Files,
        deadline: &Deadline,
    ) -> Result<&'static str> {
        let modules: &[&str] = if self.palomar {
            &["Challenge", "Solution"]
        } else {
            &["Proof"]
        };
        let mut lake = format!("name = \"publication\"\ndefaultTargets = {modules:?}\n");
        for name in modules {
            lake.push_str(&format!("\n[[lean_lib]]\nname = \"{name}\"\n"));
        }
        let manifest = project.join("lake-manifest.json");
        if manifest.try_exists()? {
            let original: Value = serde_json::from_slice(&fs::read(manifest)?)?;
            let packages = original["packages"]
                .as_array()
                .context("Missing Lake packages")?;
            if !packages.is_empty() {
                let mut pinned = Vec::new();
                for pkg in packages {
                    let name = pkg["name"].as_str().context("Missing dependency name")?;
                    let url = pkg["url"].as_str().unwrap_or_default();
                    let rev = pkg["rev"].as_str().unwrap_or_default();
                    let repo = url.strip_prefix("https://github.com/").unwrap_or_default();
                    let safe = |s: &str| {
                        !s.is_empty()
                            && !matches!(s, "." | "..")
                            && s.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                    };
                    ensure!(
                        pkg["type"] == "git"
                            && safe(name)
                            && repo.split('/').count() == 2
                            && repo.split('/').all(safe)
                            && rev.len() == 40
                            && rev
                                .bytes()
                                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                            && pkg["subDir"].is_null(),
                        "Dependency {name} needs a pinned GitHub release. Inline local definitions in the proof workspace."
                    );
                    if pkg["inherited"] != true {
                        lake.push_str(&format!(
                            "\n[[require]]\nname = \"{name}\"\ngit = \"{url}\"\nrev = \"{rev}\"\n"
                        ));
                    }
                    let config = pkg["configFile"].as_str().unwrap_or("lakefile.lean");
                    ensure!(
                        matches!(config, "lakefile.lean" | "lakefile.toml"),
                        "Unsupported Lake configuration"
                    );
                    pinned.push(json!({"type":"git","url":url,"name":name,"rev":rev,"inputRev":rev,"scope":"","configFile":config,"manifestFile":"lake-manifest.json","inherited":pkg["inherited"]==true,"subDir":null}));
                }
                files.insert("lake-manifest.json".into(),pretty(&json!({"version":"1.3.0","packagesDir":".lake/packages","packages":pinned,"name":"publication","lakeDir":".lake","fixedToolchain":false}))?);
            }
        }
        files.insert("lakefile.toml".into(), lake.into_bytes());
        files.insert(
            "lean-toolchain".into(),
            format!("{}\n", self.pin).into_bytes(),
        );
        let tmp = tempfile::tempdir()?;
        write(tmp.path(), files)?;
        let compiler = lean::Compiler::resolve(project, deadline)?;
        let run = |task: &str| {
            let mut cmd = compiler.build_command(tmp.path());
            cmd.arg(task);
            crate::process::capture(cmd, deadline)
        };
        run("build").context("Standalone lake build failed. Include local definitions as workspace dependencies and pin external packages.")?;
        let status = if !self.palomar {
            "not applicable"
        } else if cfg!(target_os = "linux")
            && std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                .any(|p| p.join("bwrap").is_file())
        {
            run("comparator").context("Palomar Comparator failed")?;
            "passed"
        } else {
            "unavailable"
        };
        for (name, bytes) in files.iter() {
            ensure!(
                fs::read(tmp.path().join(name))? == *bytes,
                "Build modified {name}"
            );
        }
        if !files.contains_key("lake-manifest.json") {
            files.insert(
                "lake-manifest.json".into(),
                fs::read(tmp.path().join("lake-manifest.json"))?,
            );
        }
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_explicit_attribution_and_license() {
        let mut meta = json!({"authors":["Example"],"maintainers":["Example"],"license":"MIT",
            "description":"Example","automation":"Example","arxiv":["math.NT"],
            "sources":[{"type":"original-proof","title":"Example","relationship":"other"}]});
        palomar::validate(&meta).unwrap();
        for key in [
            "authors",
            "maintainers",
            "license",
            "description",
            "automation",
            "arxiv",
            "sources",
        ] {
            let mut missing = meta.clone();
            missing.as_object_mut().unwrap().remove(key);
            assert!(palomar::validate(&missing).is_err(), "{key}");
        }
        meta["arxiv"] = json!(["math.UNKNOWN"]);
        assert!(palomar::validate(&meta).is_err());
        for (ver, valid) in [
            ("4.34.1", false),
            ("4.35.0-rc1", false),
            ("4.35.0-rc2", true),
            ("4.36.0", true),
            ("4.38.0-rc1", false),
        ] {
            assert_eq!(
                palomar::toolchain(&format!("leanprover/lean4:v{ver}")).is_ok(),
                valid
            );
        }
    }
    #[test]
    fn never_overwrite_an_edited_package() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let project = tmp.path();
        let publish = || -> Result<PathBuf> {
            let staged = tempfile::tempdir_in(parent(project)?)?;
            let files = Files::from([("paper/Paper.tex".into(), b"original".to_vec())]);
            write(staged.path(), &files)?;
            Package {
                proof: "Proof.lean",
                format: "paper",
                comparator: "not applicable",
                name: "example".into(),
                files,
                staged,
            }
            .commit(project)
        };
        let dir = publish()?;
        assert_eq!(publish()?, dir);
        let file = dir.join("paper/Paper.tex");
        fs::write(&file, "edited")?;
        assert!(publish().is_err());
        assert_eq!(fs::read_to_string(file)?, "edited");
        Ok(())
    }
}
