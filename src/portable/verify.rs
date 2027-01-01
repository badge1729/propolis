//! Reuse the production certificate path in a disposable copy.
use super::*;
use crate::{
    Record,
    evidence::{Conclusions, Resolution},
    model::{Graph, Verdict},
    process::{Deadline, Phase},
    publication::{self, Format, LEAN_RECEIPT, PAPER_RECEIPT},
    workspace::ReplayFailure,
};
use serde::Serialize;
use std::{sync::atomic::AtomicBool, time::Instant};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProofResult {
    root: String,
    id: String,
    revision: i64,
    // Direct material pins keep the report linear even for long helper chains.
    input_pins: Vec<crate::Link>,
    // Helpers in a batch share the digest of the complete module actually replayed.
    batch_source_hash: Option<String>,
    theorem: String,
    original_objective: bool,
    passed: bool,
    verdict: Option<Verdict>,
    objective_hash: Option<String>,
    error: Option<String>,
    diagnostics: Value,
}

#[derive(Default)]
struct Replay {
    runs: usize,
    proofs: Vec<ProofResult>,
    aborted: Option<String>,
}

impl Replay {
    fn check<'a>(
        &mut self,
        group: &[&'a Record],
        solved: &mut Conclusions<'a>,
        run: &impl Fn(&Record, &[&Record]) -> Result<lean::ProofIdentity, ReplayFailure>,
    ) -> Result<()> {
        if self.aborted.is_some() {
            return Ok(());
        }
        let Some((proof, chain)) = group.split_last() else {
            return Ok(());
        };
        self.runs += 1;
        let (identity, error, diagnostics) = match run(proof, chain) {
            Ok(identity) => (Some(identity), None, Value::Null),
            Err(ReplayFailure::Proof { .. }) if !chain.is_empty() => {
                let (left, right) = group.split_at(group.len() / 2);
                self.check(left, solved, run)?;
                return self.check(right, solved, run);
            }
            Err(ReplayFailure::Proof {
                message,
                diagnostics,
            }) => (None, Some(message), diagnostics),
            Err(ReplayFailure::Input(e)) => (None, Some(format!("{e:#}")), Value::Null),
            Err(ReplayFailure::System(e)) => {
                self.aborted = Some(format!(
                    "Replay stopped at {} in {}: {e:#}",
                    proof.id, proof.root
                ));
                return Ok(());
            }
        };
        for member in group {
            let original = member.objective_target().is_some();
            let mut verdict = None;
            if error.is_none() {
                let outcome = member.conclusion(true)?;
                solved.add(outcome);
                if original {
                    verdict = Some(outcome.verdict);
                }
            }
            self.proofs.push(ProofResult {
                root: member.root.clone(),
                id: member.id.clone(),
                revision: member.revision,
                input_pins: member.live_inputs().cloned().collect(),
                batch_source_hash: identity.as_ref().map(|i| i.source_hash.clone()),
                theorem: member.lean_name(),
                original_objective: original,
                passed: error.is_none(),
                verdict,
                objective_hash: identity.as_ref().and_then(|i| i.objective_hash.clone()),
                error: error.clone(),
                diagnostics: diagnostics.clone(),
            });
        }
        Ok(())
    }
}

#[derive(serde::Deserialize)]
struct PaperPin {
    id: String,
    revision: i64,
    sha256: String,
}

#[derive(serde::Deserialize)]
struct PublishedProof {
    root: String,
    id: String,
    revision: i64,
    status: Verdict,
    verification: crate::evidence::Verification,
}

impl PublishedProof {
    fn checked(&self) -> Result<&crate::evidence::Verification> {
        ensure!(
            !self.id.is_empty() && self.id != self.root && self.revision > 0,
            "Invalid published proof revision"
        );
        self.verification
            .validate_publication(&self.root, self.status)?;
        Ok(&self.verification)
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Publication {
    #[serde(flatten)]
    proof: PublishedProof,
    format: Format,
    lake_build: String,
    comparator: String,
    #[serde(deserialize_with = "super::inventory")]
    sha256: BTreeMap<String, String>,
    paper: PaperPin,
}

fn check_inventory(dir: &Path, format: Format) -> Result<()> {
    for name in publication::filenames() {
        let expected = name == format.receipt() || format.artifacts().any(|file| file == name);
        ensure!(
            dir.join(name).try_exists()? == expected,
            "Missing or unexpected publication artifact {name} in {}",
            dir.display()
        );
    }
    Ok(())
}

fn artifact(dir: &Path, name: &str) -> Result<PathBuf> {
    let path = dir.join(name);
    ensure!(
        path.symlink_metadata()?.is_file() && path.canonicalize()?.starts_with(dir),
        "Expected regular file {name} in {}",
        dir.display()
    );
    Ok(path)
}

fn read_json<T: serde::de::DeserializeOwned>(dir: &Path, name: &str) -> Result<T> {
    let path = artifact(dir, name)?;
    Ok(serde_json::from_slice(&crate::read_bounded(
        &path,
        publication::RECEIPT_LIMIT,
    )?)?)
}

fn plain(dir: &Path) -> Result<Value> {
    check_inventory(dir, Format::Lean)?;
    let meta: PublishedProof = read_json(dir, LEAN_RECEIPT)?;
    let identity = &meta.checked()?.identity;
    let mut budget = LIMIT;
    let source = File::open(artifact(dir, Format::Lean.proof())?)?;
    ensure!(
        transfer(source, io::sink(), &mut budget)? == identity.source_hash,
        "Lean export checksum mismatch"
    );
    Ok(
        json!({"type":"lean","artifacts":"passed","theorem":identity.theorem,
        "replay":"not run","originalObjective":"requires original workspace"}),
    )
}

fn publication(dir: &Path, replay: Option<&Deadline>) -> Result<Value> {
    let receipt: Publication = read_json(dir, PAPER_RECEIPT)?;
    let hashes = &receipt.sha256;
    let format = receipt.format;
    let palomar = format == Format::Palomar;
    let module = format.proof();
    let verification = receipt.proof.checked()?;
    ensure!(
        receipt.lake_build == "passed",
        "Missing successful Lake build"
    );
    let paper = &receipt.paper;
    ensure!(
        !paper.id.is_empty()
            && paper.id != receipt.proof.id
            && paper.id != receipt.proof.root
            && paper.revision > 0,
        "Invalid published manuscript revision"
    );
    ensure!(
        matches!(
            (format, receipt.comparator.as_str()),
            (Format::Paper, "not applicable") | (Format::Palomar, "passed" | "unavailable")
        ),
        "Inconsistent Comparator status"
    );
    ensure!(
        hashes.len() == format.artifacts().count(),
        "Unexpected publication inventory"
    );
    check_inventory(dir, format)?;
    // The isolated Lake project gets the same inputs as the original build.
    // Stream all remaining artifacts, including the PDF, directly to the hash.
    let temp = replay.map(|_| tempfile::tempdir()).transpose()?;
    let mut budget = LIMIT;
    for name in format.artifacts() {
        let hash = hashes
            .get(name)
            .with_context(|| format!("Missing {name}"))?;
        let source = File::open(artifact(dir, name)?)?;
        let actual = if let Some(temp) = &temp
            && format.build_inputs().any(|input| input == name)
        {
            let dest = temp.path().join(name);
            fs::create_dir_all(parent(&dest))?;
            transfer(source, File::create_new(dest)?, &mut budget)?
        } else {
            transfer(source, io::sink(), &mut budget)?
        };
        ensure!(actual == *hash, "Checksum mismatch for {name}");
    }
    if palomar {
        ensure!(
            hashes["Challenge.lean"] == verification.identity.target_hash,
            "Challenge digest mismatch"
        );
        ensure!(
            read_json::<Value>(dir, "comparator.json")?
                == publication::comparator(&verification.identity.theorem),
            "Comparator settings differ from the certified theorem or permitted axioms"
        );
    }
    ensure!(
        hashes[module] == verification.identity.source_hash
            && hashes["paper/Paper.md"] == receipt.paper.sha256,
        "Proof or manuscript digest mismatch"
    );
    let dir = temp.as_ref().map_or(dir, TempDir::path);
    ensure!(
        verification.toolchain.as_deref() == Some(lean::toolchain(dir)?.as_str()),
        "Toolchain differs from receipt"
    );
    for dependency in lean::dependencies(dir, false)? {
        dependency.publication_config()?;
    }
    let mut report = json!({"type":"publication","externalImports":lean::EXTERNAL_IMPORTS,"artifacts":"passed","theorem":verification.identity.theorem,"replay":"not run","originalObjective":"requires original workspace","correspondence":"human review required"});
    if let Some(deadline) = replay {
        // The proof is checked below against the exact bytes handed to Lean.
        let inputs = format
            .build_inputs()
            .filter(|name| *name != module)
            .map(|name| (name, hashes[name].clone()));
        let comparator = publication::rebuild(dir, dir, palomar, inputs, deadline)?;
        let path = dir.join(module);
        ensure!(
            crate::local::file(&path)?.is_some(),
            "Build removed {module}"
        );
        let source = String::from_utf8(crate::read_bounded(&path, lean::MAX_RESPONSE)?)?;
        ensure!(
            crate::digest(&source) == hashes[module],
            "Build changed the proof"
        );
        let result = lean::Lean::default().check(
            dir,
            &json!({"source":source,"mode":"certify","timeoutMs":deadline.remaining_ms()?}),
            deadline.cancel,
        )?;
        lean::require_theorem(&result, &verification.identity.theorem)?;
        report["replay"] = json!("passed");
        report["comparator"] = json!(comparator);
    }
    Ok(report)
}

// The same admission rules apply to standalone and embedded exports.
fn verify_package(dir: &Path, replay: Option<&Deadline>) -> Result<Option<Value>> {
    if dir.join(PAPER_RECEIPT).try_exists()? {
        return publication(dir, replay).map(Some);
    }
    if dir.join(LEAN_RECEIPT).try_exists()? {
        let report = plain(dir)?;
        ensure!(
            replay.is_none(),
            "A plain Lean export has no locked build. Replay the original workspace or paper package"
        );
        return Ok(Some(report));
    }
    for name in publication::filenames() {
        ensure!(!dir.join(name).try_exists()?, "Missing publication receipt");
    }
    Ok(None)
}

pub(super) fn publications(dir: &Path) -> Result<Vec<Value>> {
    let mut publications = vec![];
    let dist = dir.join("dist/propolis");
    if dist.is_dir() {
        let mut errors = vec![];
        for entry in fs::read_dir(dist)? {
            let entry = entry?;
            let package = entry.path();
            if !package.is_dir() {
                continue;
            }
            match verify_package(&package.canonicalize()?, None) {
                Ok(None) => continue,
                Ok(Some(mut item)) => {
                    item["directory"] = json!(entry.file_name().to_str());
                    publications.push(item);
                }
                Err(error) => errors.push(format!("{}: {error:#}", package.display())),
            }
        }
        ensure!(
            errors.is_empty(),
            "Invalid publications: {}",
            errors.join(", ")
        );
    }
    Ok(publications)
}

fn investigations(dir: &Path, summary: Summary, trust: bool, deadline: &Deadline) -> Result<Value> {
    let mut report = serde_json::to_value(summary)?;
    report["toolchain"] = json!(lean::toolchain(dir)?);
    let pins = lean::dependencies(dir, false);
    report["dependencies"] = match &pins {
        Ok(_) => json!("passed"),
        Err(e) => json!({"unavailable":e.to_string()}),
    };
    if trust {
        pins?;
    }
    report["type"] = json!("project");
    report["history"] = json!("passed");
    report["externalImports"] = json!(crate::lean::EXTERNAL_IMPORTS);
    report["replay"] = json!("not run");
    report["correspondence"] = json!("human review required");
    if trust && (dir.join("lakefile.lean").is_file() || dir.join("lakefile.toml").is_file()) {
        let manifest = lean::manifest(dir)?.context("Missing lake-manifest.json")?;
        publication::rebuild(
            dir,
            dir,
            false,
            [("lake-manifest.json", crate::digest(manifest))],
            deadline,
        )?;
    }
    let workspace = trust.then(|| Workspace::open(dir, false)).transpose()?;
    let db = Store::observer(dir)?;
    let mut objectives = vec![];
    let mut replay = Replay::default();
    for root in db.root_ids()? {
        let mut review = db.objective_review(&root)?;
        let mut solved = Conclusions::default();
        let mut claims = vec![];
        let graph = Graph::new(db.heads(&root)?);
        for group in graph.replay_groups() {
            for proof in &group {
                if let Some(target) = proof.target().filter(|l| l.id == root) {
                    let statement = db.pinned_proposition(proof)?;
                    claims.push(json!({"statement":statement,"id":proof.id,"theorem":proof.lean_name(),
                        "direction":target.rel,"targetRevision":target.revision,"premises":proof.refs("requires").collect::<Vec<_>>()}));
                }
            }
            if let Some(ws) = &workspace {
                replay.check(&group, &mut solved, &|proof, chain| {
                    ws.replay(&graph, proof, chain, deadline)
                })?;
            }
        }
        let goal = graph.get(&root)?;
        review["resolution"] = match solved.resolve(goal, !db.matches_opening(&root, goal.version)?)
        {
            Resolution::Open => json!("unverified"),
            Resolution::Conflict => json!("conflict"),
            Resolution::Resolved(primary, proofs) => json!({
                "verdict":primary.verdict,"direction":primary.target.rel,"proof":primary.id,"proofs":proofs
            }),
        };
        review["claims"] = Value::Array(claims);
        objectives.push(review);
    }
    report["objectives"] = Value::Array(objectives);
    if trust {
        report["freshRuns"] = json!(replay.runs);
        report["replay"] = json!(if let Some(error) = replay.aborted {
            report["aborted"] = json!(error);
            "failed"
        } else if replay.proofs.is_empty() {
            "no proofs"
        } else if replay.proofs.iter().all(|p| p.passed) {
            "passed"
        } else {
            "failed"
        });
        report["proofs"] = serde_json::to_value(replay.proofs)?;
    }
    Ok(report)
}

/// Verify a snapshot, project, or publication in isolation. Execution requires trust.
pub fn verify(path: &Path, trust: bool) -> Result<Value> {
    let path = path.canonicalize()?;
    let deadline = Deadline {
        phase: Phase::Publication(&|| false),
        cancel: &AtomicBool::new(false),
        end: Instant::now() + Duration::from_secs(600),
    };
    if path.is_dir() && !Store::database_exists(&path)? {
        return verify_package(&path, trust.then_some(&deadline))?
            .context("No Propolis workspace or publication found");
    }
    let tmp = TempDir::new()?;
    let summary = if path.is_file() {
        extract(&path, tmp.path(), false)?
    } else {
        let (_, budget) = capture(&path, tmp.path(), |name, src, budget| {
            let dest = tmp.path().join(name);
            fs::create_dir_all(parent(&dest))?;
            transfer(File::open(src)?, File::create_new(dest)?, budget)
        })?;
        ensure!(
            tmp.path().join(DB).metadata()?.len() <= budget,
            "Snapshot exceeds 16 GiB"
        );
        Summary::check(tmp.path(), None)?
    };
    investigations(tmp.path(), summary, trust, &deadline)
}

#[test]
#[ignore = "requires the pinned Lean toolchain"]
fn replay_isolates_failed_helpers_and_never_publishes() -> Result<()> {
    let temp = TempDir::new()?;
    let dir = temp.path();
    {
        let w = Workspace::open(dir, false)?;
        let root =
            w.handle(json!({"op":"open","objective":"Replay","formal":"True"}))?["root"].clone();
        w.handle(json!({"op":"write","formal":"True"}))?;
        w.handle(json!({"op":"write","proves":"@1","name":"first","lean":"trivial"}))?;
        w.handle(json!({"op":"write","proves":"@1","name":"broken","uses":["@2"],"lean":"sorry"}))?;
        w.handle(
            json!({"op":"write","proves":root,"name":"answer","uses":["@2"],"lean":"exact first"}),
        )?;
    }
    let deadline = Deadline {
        phase: Phase::Publication(&|| false),
        cancel: &AtomicBool::new(false),
        end: Instant::now() + Duration::from_secs(600),
    };
    let report = investigations(dir, Summary::check(dir, None)?, true, &deadline)?;
    assert_eq!(report["replay"], "failed", "{report}");
    let results = report["proofs"].as_array().unwrap();
    for (id, passed) in [("@2", true), ("@3", false), ("@4", true)] {
        let outcome = results.iter().find(|p| p["id"] == id).unwrap();
        assert_eq!(outcome["passed"], passed, "{report}");
        assert_eq!(outcome["revision"], 1);
        if id == "@4" {
            assert!(
                outcome["inputPins"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|pin| pin["rel"] == "uses" && pin["id"] == "@2" && pin["revision"] == 1)
            );
        }
        assert_eq!(
            outcome["batchSourceHash"]
                .as_str()
                .is_some_and(|s| s.len() == 64),
            passed
        );
    }
    assert_eq!(report["objectives"][0]["resolution"]["proof"], "@4");
    assert!(!dir.join("dist").exists());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Kind, Link};

    #[test]
    fn intact_files_do_not_excuse_contradictory_certificates() -> Result<()> {
        let dir = TempDir::new()?;
        let source = "theorem answer : True := by trivial";
        fs::write(dir.path().join("Proof.lean"), source)?;
        let mut receipt = json!({"root":"r","id":"@1","revision":1,"status":"replayed","verification":{
            "mode":"certify","kernelReplay":true,"freshReplay":true,"theorem":"answer",
            "root":true,"target":"r","direction":"proves","objectiveRevision":1,"objectiveStatus":"original",
            "toolchain":"leanprover/lean4:v4.36.0","leanVersion":"4.36.0",
            "axioms":["Classical.choice"],"compilerSha256":crate::digest("compiler"),
            "importCheck":{"scope":"compiledImports","rebuiltFromSource":false,
                "projectModules":2,"sourceTimesChecked":1,"sourceHashesChecked":1},
            "sourceHash":crate::digest(source),"targetHash":crate::digest("statement"),
            "objectiveHash":crate::digest("goal"),"environment":crate::digest("toolchain")
        }});
        let check = |receipt: &Value| -> Result<Value> {
            fs::write(dir.path().join("Proof.json"), serde_json::to_vec(receipt)?)?;
            verify(dir.path(), false)
        };
        check(&receipt)?;
        for (field, change) in [
            ("/verification/mode", json!("check")),
            ("/verification/kernelReplay", json!(false)),
            ("/verification/freshReplay", json!(false)),
            ("/verification/objectiveHash", Value::Null),
            ("/verification/objectiveRevision", json!(2)),
            ("/verification/leanVersion", json!("4.35.0")),
            ("/verification/axioms", json!(["sorryAx"])),
            ("/verification/compilerSha256", json!("incomplete")),
            ("/verification/importCheck/rebuiltFromSource", json!(true)),
            ("/verification/importCheck/sourceHashesChecked", json!(2)),
            ("/root", json!("different")),
            ("/id", json!("r")),
            ("/revision", json!(0)),
            ("/status", json!("refuted")),
        ] {
            let mut invalid = receipt.clone();
            *invalid.pointer_mut(field).unwrap() = change;
            assert!(check(&invalid).is_err(), "{field}");
        }
        receipt["status"] = json!("refuted");
        receipt["verification"]["direction"] = json!("refutes");
        check(&receipt)?;
        Ok(())
    }

    #[test]
    fn oversized_receipts_are_rejected_before_decoding() -> Result<()> {
        let dir = TempDir::new()?;
        let path = dir.path().join("Proof.json");
        File::create(path)?.set_len(publication::RECEIPT_LIMIT + 1)?;
        let err = read_json::<Value>(&dir.path().canonicalize()?, "Proof.json").unwrap_err();
        assert!(err.to_string().contains("exceeds"), "{err}");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn plain_artifacts_cannot_be_symlinks() -> Result<()> {
        let dir = TempDir::new()?;
        let path = dir.path().canonicalize()?;
        fs::write(path.join("other.lean"), "test")?;
        std::os::unix::fs::symlink("other.lean", path.join("Proof.lean"))?;
        assert!(artifact(&path, "Proof.lean").is_err());
        Ok(())
    }

    #[test]
    fn replay_never_refreshes_a_stale_helper_pin() -> Result<()> {
        let dir = TempDir::new()?;
        let ws = Workspace::open(dir.path(), false)?;
        let root = ws.handle(json!({"op":"open","objective":"Replay","formal":"True"}))?["root"]
            .as_str()
            .unwrap()
            .to_owned();
        ws.handle(json!({"op":"write","formal":"True"}))?;
        ws.handle(json!({"op":"write","proves":"@1","name":"first","lean":"trivial"}))?;
        ws.handle(
            json!({"op":"write","proves":root,"name":"answer","uses":["@2"],"lean":"exact first"}),
        )?;
        ws.handle(json!({"op":"write","id":"@2","revision":1,"lean":"exact True.intro"}))?;
        let db = Store::observer(dir.path())?;
        let graph = Graph::new(db.heads(&root)?);
        let proof = graph.get("@3")?;
        assert!(graph.stale.contains("@3"));
        let deadline = Deadline {
            phase: Phase::Publication(&|| false),
            cancel: &AtomicBool::new(false),
            end: Instant::now() + Duration::from_secs(30),
        };
        let mut replay = Replay::default();
        let mut solved = Conclusions::default();
        replay.check(&[proof], &mut solved, &|p, c| {
            ws.replay(&graph, p, c, &deadline)
        })?;
        assert!(
            replay.proofs[0]
                .error
                .as_deref()
                .unwrap()
                .contains("Recheck")
        );
        assert_eq!(db.head_revision(&root, "@3")?, 1);
        assert!(matches!(
            solved.resolve(graph.get(&root)?, false),
            Resolution::Open
        ));
        Ok(())
    }

    #[test]
    fn replay_forwards_the_remaining_budget_including_cold_start() -> Result<()> {
        let mut deadline = Deadline {
            phase: Phase::Publication(&|| false),
            cancel: &AtomicBool::new(false),
            end: Instant::now() + Duration::from_secs(300),
        };
        let budget = deadline.remaining_ms()?;
        assert!(budget > lean::DEFAULT_TIME && budget <= 300_000);
        deadline.end = Instant::now() + Duration::from_secs(10);
        assert!(deadline.remaining_ms()? <= 10_000);
        deadline.end = Instant::now();
        assert!(deadline.remaining_ms().is_err());
        Ok(())
    }

    fn proof(id: &str, rel: &str) -> Record {
        Record {
            id: id.into(),
            root: "r".into(),
            body: crate::Body::from(Kind::Proof),
            links: vec![Link {
                id: "r".into(),
                rel: rel.into(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn system_errors_stop_the_entire_run_without_splitting() -> Result<()> {
        let p = proof("@1", "proves");
        let mut replay = Replay::default();
        let mut solved = Conclusions::default();
        replay.check(&[&p; 250], &mut solved, &|_, _| {
            Err(anyhow::anyhow!("compiler unavailable").into())
        })?;
        replay.check(&[&p], &mut solved, &|_, _| {
            panic!("restarted failed compiler")
        })?;
        assert_eq!(replay.runs, 1);
        assert!(replay.aborted.unwrap().contains("compiler unavailable"));
        assert!(replay.proofs.is_empty());
        Ok(())
    }

    #[test]
    fn local_errors_do_not_erase_valid_or_competing_conclusions() -> Result<()> {
        let goal = Record {
            id: "r".into(),
            root: "r".into(),
            body: crate::Body::Problem(Default::default()),
            ..Default::default()
        };
        let a = proof("@1", "proves");
        let b = proof("@2", "proves");
        let c = proof("@3", "refutes");
        let mut solved = Conclusions::default();
        let mut replay = Replay::default();
        replay.check(&[&a], &mut solved, &|_, _| {
            Err(ReplayFailure::Input(anyhow::anyhow!("stale")))
        })?;
        let checked = |proof: &Record, _: &[&Record]| {
            Ok(lean::ProofIdentity {
                source_hash: "source".into(),
                target_hash: "target".into(),
                theorem: proof.lean_name(),
                environment: "env".into(),
                objective_hash: Some("hash".into()),
            })
        };
        replay.check(&[&a], &mut solved, &checked)?;
        replay.check(&[&b], &mut solved, &checked)?;
        assert!(matches!(solved.resolve(&goal, true), Resolution::Open));
        let Resolution::Resolved(first, ids) = solved.resolve(&goal, false) else {
            panic!("missing proofs")
        };
        assert_eq!(first.id, "@1");
        assert_eq!(ids, ["@1", "@2"]);
        replay.check(&[&c], &mut solved, &checked)?;
        assert!(matches!(solved.resolve(&goal, false), Resolution::Conflict));
        assert!(replay.aborted.is_none());
        Ok(())
    }
}
