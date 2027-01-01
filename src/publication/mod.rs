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
pub(crate) use palomar::{comparator, metadata_schema};
pub(crate) fn palomar_support(pin: &str) -> Result<()> {
    palomar::toolchain(pin)
}
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

// These are the only files carried by archives and recognized on verification.
pub(crate) const LEAN_RECEIPT: &str = "Proof.json";
pub(crate) const PAPER_RECEIPT: &str = "verification/Receipt.json";
const PROOF: &str = "Proof.lean";
const SOLUTION: &str = "Solution.lean";
const PAPER: &[&str] = &[
    "Paper.pdf",
    "paper/Paper.md",
    "paper/Paper.tex",
    "README.md",
];
const LAKE: &[&str] = &["lakefile.toml", "lake-manifest.json", "lean-toolchain"];
const PALOMAR: &[&str] = &[
    "Challenge.lean",
    "formalization.yaml",
    "comparator.json",
    "LICENSE",
];

pub(crate) fn filenames() -> impl Iterator<Item = &'static str> {
    [LEAN_RECEIPT, PAPER_RECEIPT, PROOF, SOLUTION]
        .into_iter()
        .chain(PAPER.iter().chain(LAKE).chain(PALOMAR).copied())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Format {
    // Lean alone is requested by omitting the manuscript.
    #[serde(skip_deserializing)]
    Lean,
    #[default]
    Paper,
    Palomar,
}

impl Format {
    pub fn proof(self) -> &'static str {
        if self == Self::Palomar {
            SOLUTION
        } else {
            PROOF
        }
    }

    pub fn receipt(self) -> &'static str {
        if self == Self::Lean {
            LEAN_RECEIPT
        } else {
            PAPER_RECEIPT
        }
    }

    pub fn build_inputs(self) -> impl Iterator<Item = &'static str> {
        let common = if self == Self::Lean { &[][..] } else { LAKE };
        let extra = if self == Self::Palomar {
            PALOMAR
        } else {
            &[][..]
        };
        std::iter::once(self.proof()).chain(common.iter().chain(extra).copied())
    }

    pub fn artifacts(self) -> impl Iterator<Item = &'static str> {
        let paper = if self == Self::Lean { &[][..] } else { PAPER };
        self.build_inputs().chain(paper.iter().copied())
    }
}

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
                    crate::local::directory(&parent)?,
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
    #[serde(default)]
    format: Format,
    #[serde(default)]
    metadata: Value,
}
pub(crate) struct Manuscript {
    document: Record,
    title: String,
    body: String,
    meta: Value,
    format: Format,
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
        self.format == Format::Palomar
    }
    pub fn load(&self, db: &Store, proof: &Record, project: &Path) -> Result<Manuscript> {
        let graph = Graph::new(db.inputs(&proof.root, &[&self.paper])?);
        let record = graph.current(&self.paper)?;
        ensure!(
            matches!(record.kind(), Kind::Document | Kind::Argument),
            "The manuscript must be a saved document"
        );
        if let Some(rev) = self.paper_revision {
            require_revision(rev, record)?;
        }
        // Validate the immutable claim before queuing any certification.
        // A plain document does not need a conclusion link.
        if let Some(claim) = record.target() {
            ensure!(
                !record.has_premises(),
                "The manuscript assumes additional premises. Select an unconditional written proof."
            );
            ensure!(
                proof
                    .objective_target()
                    .is_some_and(|target| claim.id == target.id
                        && claim.version == target.version
                        && claim.rel == target.rel),
                "The manuscript claims a different result. Select a document for this proof or correct its target."
            );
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
            format: self.format,
        })
    }
}

type Files = BTreeMap<String, Vec<u8>>;
pub(crate) const RECEIPT_LIMIT: u64 = 256 << 20;
fn pretty(v: &Value) -> Result<Vec<u8>> {
    let mut b = serde_json::to_vec_pretty(v)?;
    b.push(b'\n');
    ensure!(
        b.len() as u64 <= RECEIPT_LIMIT,
        "Publication metadata exceeds {RECEIPT_LIMIT} bytes"
    );
    Ok(b)
}

pub(crate) struct Package {
    pub format: Format,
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
    fn stage(
        project: &Path,
        theorem: &str,
        files: Files,
        format: Format,
        comparator: &'static str,
    ) -> Result<Self> {
        let receipt = files
            .get(format.receipt())
            .context("Missing publication receipt")?;
        let suffix = match format {
            Format::Lean => "",
            Format::Paper => "-paper",
            Format::Palomar => "-palomar",
        };
        let stem: String = theorem.chars().take(40).collect();
        let mut name = format!("{stem}{suffix}-{}", &digest(receipt)[..16]);
        // Lean namespaces such as Aux.bound must also pack and restore on Windows.
        if crate::local::windows_device(&name) {
            name.insert(0, '_');
        }
        let staged = tempfile::tempdir_in(parent(project)?)?;
        write(staged.path(), &files)?;
        Ok(Self {
            format,
            comparator,
            name,
            files,
            staged,
        })
    }

    pub fn build(
        project: &Path,
        cert: &crate::workspace::Certificate,
        paper: Option<&Manuscript>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self> {
        let theorem = &cert.receipt.verification.identity.theorem;
        ensure!(lean::identifier(theorem), "Missing Lean theorem name");
        ensure!(
            cert.receipt.verification.identity.source_hash == digest(&cert.source),
            "Certified source mismatch"
        );
        if let Some(paper) = paper {
            return paper.build(project, cert, cancelled);
        }
        Self::plain(
            project,
            theorem,
            &cert.source,
            &serde_json::to_value(&cert.receipt)?,
        )
    }

    fn plain(project: &Path, theorem: &str, source: &str, receipt: &Value) -> Result<Self> {
        let files = Files::from([
            (PROOF.into(), source.as_bytes().to_vec()),
            (LEAN_RECEIPT.into(), pretty(receipt)?),
        ]);
        Self::stage(project, theorem, files, Format::Lean, "not applicable")
    }

    #[cfg(test)]
    fn commit(&self, project: &Path) -> Result<PathBuf> {
        let (dir, created) = self.publish(project)?;
        if !created {
            self.compare(&dir, &|| false)?;
        }
        Ok(dir)
    }

    pub fn publish(&self, project: &Path) -> Result<(PathBuf, bool)> {
        let dir = parent(project)?.join(&self.name);
        if !dir.try_exists()? {
            match crate::publish_directory(self.staged.path(), &dir) {
                Ok(()) => return Ok((dir, true)),
                Err(e) if !dir.try_exists()? => return Err(e).context("Publishing proof package"),
                Err(_) => {}
            }
        }
        Ok((dir, false))
    }

    pub fn compare(&self, dir: &Path, cancelled: &dyn Fn() -> bool) -> Result<()> {
        let mut count = 0;
        // A local lake build adds a cache beside the published files.
        let entries = walkdir::WalkDir::new(dir)
            .follow_root_links(false)
            .into_iter()
            .filter_entry(|entry| {
                !(entry.depth() == 1
                    && entry.file_type().is_dir()
                    && entry.file_name() == ".lake"
                    && self.format != Format::Lean)
            });
        for entry in entries {
            ensure!(!cancelled(), "Publication cancelled");
            let entry = entry?;
            let file = entry
                .path()
                .strip_prefix(dir)?
                .to_str()
                .context("Invalid publication path")?
                .replace(std::path::MAIN_SEPARATOR, "/");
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
                    && self.files.get(&file).is_some_and(|expected| {
                        crate::read_bounded(entry.path(), expected.len() as u64)
                            .is_ok_and(|actual| actual == *expected)
                    }),
                "Existing publication changed at {}. Preserve or move it before retrying.",
                entry.path().display()
            );
            count += 1;
        }
        ensure!(
            count == self.files.len(),
            "Existing publication is incomplete"
        );
        Ok(())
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
    pub fn check_current(&self, db: &Store) -> Result<()> {
        let graph = Graph::new(db.inputs(&self.document.root, &[&self.document.id])?);
        require_revision(self.document.revision, graph.current(&self.document.id)?)
    }
    fn build(
        &self,
        project: &Path,
        cert: &crate::workspace::Certificate,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Package> {
        let export = &cert.receipt;
        let verification = &export.verification;
        let source = cert.source.as_str();
        let theorem = verification.identity.theorem.as_str();
        let challenge = cert.challenge.as_deref();
        let format = self.format;
        let proof = format.proof();
        let mut files = Files::new();
        files.insert(proof.into(), source.as_bytes().to_vec());
        if self.format == Format::Palomar {
            let challenge = challenge.context("Missing Palomar challenge")?;
            ensure!(
                verification.identity.target_hash == digest(challenge),
                "Certified challenge mismatch"
            );
            palomar::files(self, challenge, source, theorem, &mut files)?;
        }
        let deadline = Deadline {
            phase: Phase::Publication(cancelled),
            cancel: &AtomicBool::new(false),
            end: Instant::now() + Duration::from_millis(crate::PACKAGE_MS),
        };
        ensure!(
            verification.toolchain.as_deref() == Some(self.pin.as_str()),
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
        if self.format == Format::Palomar {
            readme.push_str(&format!("## Palomar\n\n[Challenge](Challenge.lean) and [solution](Solution.lean) are separate modules. Run `lake comparator` on Linux with Bubblewrap. Comparator at export was {comparator}. Review [attribution and disclosures](formalization.yaml) before submitting.\n\n"));
        }
        readme.push_str("## Typesetting\n\nRun `tectonic --untrusted paper/Paper.tex --outdir .` to rebuild the PDF.\n");
        files.insert("README.md".into(), readme.into_bytes());
        ensure!(
            format.artifacts().all(|name| files.contains_key(name))
                && files.len() == format.artifacts().count(),
            "Unexpected publication inventory"
        );
        let hashes: BTreeMap<_, _> = files
            .iter()
            .map(|(name, data)| (name, digest(data)))
            .collect();
        let receipt = pretty(
            &json!({"format":format,"paper":self.pin(),"verification":verification,"status":export.status,"id":export.id,"revision":export.revision,"root":export.root,"lakeBuild":"passed","comparator":comparator,"sha256":hashes}),
        )?;
        files.insert(PAPER_RECEIPT.into(), receipt);
        Package::stage(project, theorem, files, format, comparator)
    }

    fn rebuild(
        &self,
        project: &Path,
        files: &mut Files,
        deadline: &Deadline,
    ) -> Result<&'static str> {
        let modules: &[&str] = if self.format == Format::Palomar {
            &["Challenge", "Solution"]
        } else {
            &["Proof"]
        };
        let mut lake = format!("name = \"publication\"\ndefaultTargets = {modules:?}\n");
        for name in modules {
            lake.push_str(&format!("\n[[lean_lib]]\nname = \"{name}\"\n"));
        }
        let mut pinned = Vec::new();
        for package in lean::dependencies(project, false)? {
            let (name, url, rev) = (&package.name, &package.url, &package.rev);
            let config = package.publication_config()?;
            if !package.inherited {
                lake.push_str(&format!(
                    "\n[[require]]\nname = \"{name}\"\ngit = \"{url}\"\nrev = \"{rev}\"\n"
                ));
            }
            pinned.push(json!({
                "type":"git", "url":url, "name":name, "rev":rev, "inputRev":rev,
                "scope":"", "configFile":config, "manifestFile":"lake-manifest.json",
                "inherited":package.inherited, "subDir":null
            }));
        }
        if !pinned.is_empty() {
            files.insert(
                "lake-manifest.json".into(),
                pretty(&json!({
                    "version":"1.3.0", "packagesDir":".lake/packages", "packages":pinned,
                    "name":"publication", "lakeDir":".lake", "fixedToolchain":false
                }))?,
            );
        }
        files.insert("lakefile.toml".into(), lake.into_bytes());
        files.insert(
            "lean-toolchain".into(),
            format!("{}\n", self.pin).into_bytes(),
        );
        let tmp = tempfile::tempdir()?;
        write(tmp.path(), files)?;
        let status = rebuild(
            project,
            tmp.path(),
            self.format == Format::Palomar,
            files
                .iter()
                .map(|(name, bytes)| (name.as_str(), digest(bytes))),
            deadline,
        )?;
        if !files.contains_key("lake-manifest.json") {
            files.insert(
                "lake-manifest.json".into(),
                lean::manifest(tmp.path())?.context("Build did not produce lake-manifest.json")?,
            );
        }
        Ok(status)
    }
}

pub(crate) fn rebuild<'a>(
    project: &Path,
    dir: &Path,
    palomar: bool,
    inputs: impl IntoIterator<Item = (&'a str, String)>,
    deadline: &Deadline,
) -> Result<&'static str> {
    let compiler = lean::Compiler::resolve(project, deadline)?;
    let run = |task: &str| {
        let mut cmd = compiler.build_command(dir);
        cmd.arg(task);
        crate::process::capture(cmd, deadline)
    };
    run("build").context("Standalone lake build failed. Include local definitions as workspace dependencies and pin external packages.")?;
    let status = if !palomar {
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
    // A build can run package code. Both export and replay must still
    // have the exact inputs they were asked to build.
    for (name, hash) in inputs {
        deadline.check()?;
        let path = dir.join(name);
        ensure!(
            crate::local::file(&path)?.is_some_and(|file| file.len() <= lean::MAX_RESPONSE)
                && crate::file_digest(&path)? == hash,
            "Build modified {name}"
        );
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_manuscript_claims_must_match_the_selected_proof() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ws = crate::Workspace::open(dir.path(), false)?;
        let opened = ws.handle(json!({"op":"open","objective":"Truth","formal":"True"}))?;
        let root = opened["root"].as_str().unwrap();
        ws.handle(json!({"op":"write","proves":root,"lean":"trivial"}))?;
        ws.handle(json!({"op":"write","content":"By construction.","proves":root}))?;
        ws.handle(json!({"op":"write","content":"A counterexample.","refutes":root}))?;
        let err = ws
            .handle(json!({"op":"finalize","id":"@1","paper":"@3"}))
            .unwrap_err();
        assert!(err.to_string().contains("different result"), "{err:#}");
        ws.handle(json!({"op":"write","formal":"False"}))?;
        ws.handle(
            json!({"op":"write","content":"By contradiction.","proves":root,"requires":["@4"]}),
        )?;
        let err = ws
            .handle(json!({"op":"finalize","id":"@1","paper":"@5"}))
            .unwrap_err();
        assert!(err.to_string().contains("additional premises"), "{err:#}");
        assert_eq!(ws.handle(json!({"op":"jobs"}))?["jobs"], json!([]));
        let db = Store::observer(dir.path())?;
        let proof = db.record(root, "@1", 1)?;
        let paper =
            Request::parse(&json!({"paper":"@2"}))?
                .unwrap()
                .load(&db, &proof, dir.path())?;
        paper.check_current(&db)?;
        ws.handle(json!({"op":"write","id":paper.document.id,"revision":1,"content":"Revised."}))?;
        assert!(paper.check_current(&Store::observer(dir.path())?).is_err());
        Ok(())
    }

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
            let files = Files::from([
                (PAPER_RECEIPT.into(), b"{}".to_vec()),
                ("paper/Paper.tex".into(), b"original".to_vec()),
                ("lakefile.toml".into(), b"name = \"publication\"".to_vec()),
            ]);
            Package::stage(project, "Aux.bound", files, Format::Paper, "not applicable")?
                .commit(project)
        };
        let dir = publish()?;
        assert!(
            dir.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("_Aux.bound-paper-")
        );
        assert_eq!(publish()?, dir);
        let cache = dir.join(".lake/build");
        fs::create_dir_all(&cache)?;
        fs::write(cache.join("Proof.olean"), "local build")?;
        assert_eq!(publish()?, dir);
        assert_eq!(
            fs::read_to_string(cache.join("Proof.olean"))?,
            "local build"
        );
        let file = dir.join("paper/Paper.tex");
        #[cfg(unix)]
        {
            // A literal backslash is part of a Unix filename, never a separator.
            let other = dir.join(r"paper\Paper.tex");
            fs::rename(&file, &other)?;
            assert!(publish().is_err());
            fs::rename(other, &file)?;
        }
        fs::write(&file, "edited")?;
        assert!(publish().is_err());
        assert_eq!(fs::read_to_string(file)?, "edited");
        Ok(())
    }
    #[test]
    fn repeated_publication_preserves_local_edits_and_separates_receipts() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let project = tmp.path();
        let publish = |project: &Path, receipt: &Value, source: &str| {
            Package::plain(project, "Parity.odd", source, receipt)?.commit(project)
        };
        let receipt = json!({"verification":{"theorem":"Parity.odd"},"revision":1});
        let source = "theorem Parity.odd : True := by\n  trivial\n";
        let before = lean::fingerprint(project)?;
        let dir = publish(project, &receipt, source)?;
        assert_eq!(lean::fingerprint(project)?, before);
        assert_eq!(publish(project, &receipt, source)?, dir);
        let proof = dir.join("Proof.lean");
        assert_eq!(fs::read_to_string(&proof)?, source);
        fs::write(&proof, "local edit")?;
        assert!(publish(project, &receipt, source).is_err());
        let mut next = receipt;
        next["revision"] = json!(2);
        assert_ne!(publish(project, &next, source)?, dir);
        assert_eq!(fs::read_to_string(proof)?, "local edit");
        Ok(())
    }
}
