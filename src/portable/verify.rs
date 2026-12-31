//! Reuse the production certificate path in a disposable copy.
use super::*;
use crate::{
    Record,
    evidence::{Conclusions, Resolution},
    model::{Graph, Verdict},
    workspace::ReplayFailure,
};
use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProofResult {
    root: String,
    id: String,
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
        run: &impl Fn(&Record, &[&Record]) -> Result<Option<String>, ReplayFailure>,
    ) -> Result<()> {
        if self.aborted.is_some() {
            return Ok(());
        }
        let Some((proof, chain)) = group.split_last() else {
            return Ok(());
        };
        self.runs += 1;
        let (hash, error, diagnostics) = match run(proof, chain) {
            Ok(hash) => (hash, None, Value::Null),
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
                theorem: member.lean_name(),
                original_objective: original,
                passed: error.is_none(),
                verdict,
                objective_hash: hash.clone(),
                error: error.clone(),
                diagnostics: diagnostics.clone(),
            });
        }
        Ok(())
    }
}

fn rebuild_locked(dir: &Path, palomar: bool, deadline: &Deadline) -> Result<&'static str> {
    let manifest = fs::read(dir.join("lake-manifest.json"))?;
    let comparator = crate::publication::rebuild(dir, dir, palomar, deadline)?;
    ensure!(
        manifest == fs::read(dir.join("lake-manifest.json"))?,
        "Lake changed dependency pins"
    );

    Ok(comparator)
}

#[derive(serde::Deserialize)]
struct PaperPin {
    sha256: String,
}

#[derive(serde::Deserialize)]
struct Publication {
    format: String,
    sha256: BTreeMap<String, String>,
    paper: PaperPin,
    verification: crate::evidence::Verification,
}

fn inventory<'a>(dir: &Path, expected: impl Iterator<Item = &'a str>) -> Result<()> {
    let expected: HashSet<_> = expected.collect();
    for name in crate::publication::artifacts(false)
        .chain(crate::publication::artifacts(true))
        .chain(["Proof.json", "verification/Receipt.json"])
        .collect::<HashSet<_>>()
    {
        ensure!(
            dir.join(name).try_exists()? == expected.contains(name),
            "Missing or unexpected publication artifact {} in {}",
            name,
            dir.display()
        );
    }
    Ok(())
}

fn plain(dir: &Path) -> Result<Value> {
    #[derive(serde::Deserialize)]
    struct Plain {
        verification: crate::evidence::Verification,
    }
    inventory(dir, ["Proof.json", "Proof.lean"].into_iter())?;
    let meta: Plain = serde_json::from_slice(&fs::read(dir.join("Proof.json"))?)?;
    ensure!(
        crate::digest(fs::read(dir.join("Proof.lean"))?) == meta.verification.identity.source_hash,
        "Lean export checksum mismatch"
    );
    Ok(
        json!({"type":"lean","artifacts":"passed","theorem":meta.verification.identity.theorem,
        "replay":"not run","originalObjective":"requires original workspace"}),
    )
}

fn publication(dir: &Path, replay: Option<&Deadline>) -> Result<Value> {
    let receipt: Publication =
        serde_json::from_slice(&fs::read(dir.join("verification/Receipt.json"))?)?;
    let hashes = &receipt.sha256;
    let palomar = match receipt.format.as_str() {
        "paper" => false,
        "palomar" => true,
        _ => bail!("Unknown publication format"),
    };
    let module = if palomar {
        "Solution.lean"
    } else {
        "Proof.lean"
    };
    let verification = &receipt.verification;
    ensure!(
        hashes.len() == crate::publication::artifacts(palomar).count(),
        "Unexpected publication inventory"
    );
    inventory(
        dir,
        crate::publication::artifacts(palomar).chain(["verification/Receipt.json"]),
    )?;
    for name in crate::publication::artifacts(palomar) {
        ensure!(hashes.contains_key(name), "Missing {name}");
    }
    if palomar {
        ensure!(
            hashes["Challenge.lean"] == verification.identity.target_hash,
            "Challenge digest mismatch"
        );
    }
    ensure!(
        hashes[module] == verification.identity.source_hash
            && hashes["paper/Paper.md"] == receipt.paper.sha256,
        "Proof or manuscript digest mismatch"
    );
    let temp = tempfile::tempdir()?;
    let mut budget = LIMIT;
    for (name, hash) in hashes {
        ensure!(
            valid(&format!("dist/propolis/package/{name}")),
            "Unexpected publication path"
        );
        let src = dir.join(name);
        ensure!(
            src.symlink_metadata()?.is_file() && src.canonicalize()?.starts_with(dir),
            "Expected regular file {name}"
        );
        let dest = temp.path().join(name);
        fs::create_dir_all(parent(&dest))?;
        ensure!(
            transfer(File::open(src)?, File::create_new(dest)?, &mut budget)? == *hash,
            "Checksum mismatch for {name}"
        );
    }
    ensure!(
        verification.toolchain.as_deref() == Some(lean::toolchain(temp.path())?.as_str()),
        "Toolchain differs from receipt"
    );
    lean::dependencies(temp.path(), false)?;
    let mut report = json!({"type":"publication","externalImports":lean::EXTERNAL_IMPORTS,"artifacts":"passed","theorem":verification.identity.theorem,"replay":"not run","originalObjective":"requires original workspace","correspondence":"human review required"});
    if let Some(deadline) = replay {
        let dir = temp.path();
        let comparator = rebuild_locked(dir, palomar, deadline)?;
        let source = fs::read_to_string(dir.join(module))?;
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
            let result = if package.join("verification/Receipt.json").is_file() {
                publication(&package.canonicalize()?, None)
            } else if package.join("Proof.json").is_file() {
                plain(&package)
            } else {
                if inventory(&package, std::iter::empty()).is_ok() {
                    continue;
                }
                Err(anyhow::anyhow!("Missing publication receipt"))
            };
            match result {
                Ok(mut item) => {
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
    let mut report = serde_json::to_value(&summary)?;
    report["toolchain"] = json!(lean::toolchain(dir)?);
    let pins = lean::dependencies(dir, false);
    report["dependencies"] = match &pins {
        Ok(()) => json!("passed"),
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
        rebuild_locked(dir, false, deadline)?;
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
                    ws.replay(proof, chain, deadline)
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
        review["claims"] = json!(claims);
        objectives.push(review);
    }
    report["objectives"] = json!(objectives);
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
    if path.is_dir() && path.join("verification/Receipt.json").is_file() {
        return publication(&path, trust.then_some(&deadline));
    }
    if path.is_dir() && !path.join(DB).is_file() && path.join("Proof.json").is_file() {
        let report = plain(&path)?;
        ensure!(
            !trust,
            "A plain Lean export has no locked build. Replay the original workspace or paper package"
        );
        return Ok(report);
    }
    let tmp = TempDir::new()?;
    let summary = if path.is_file() {
        extract(&path, tmp.path())?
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
        assert_eq!(
            results.iter().find(|p| p["id"] == id).unwrap()["passed"],
            passed,
            "{report}"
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
        replay.check(&[&a], &mut solved, &|_, _| Ok(Some("hash".into())))?;
        replay.check(&[&b], &mut solved, &|_, _| Ok(Some("hash".into())))?;
        assert!(matches!(solved.resolve(&goal, true), Resolution::Open));
        let Resolution::Resolved(first, ids) = solved.resolve(&goal, false) else {
            panic!("missing proofs")
        };
        assert_eq!(first.id, "@1");
        assert_eq!(ids, ["@1", "@2"]);
        replay.check(&[&c], &mut solved, &|_, _| Ok(Some("hash".into())))?;
        assert!(matches!(solved.resolve(&goal, false), Resolution::Conflict));
        assert!(replay.aborted.is_none());
        Ok(())
    }
}
