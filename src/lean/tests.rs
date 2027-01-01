use super::*;
use std::{fs, sync::atomic::Ordering, thread};

#[test]
fn lake_pins_have_one_identity_and_publications_require_portable_sources() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let read = |packages: Value| {
        fs::write(
            dir.path().join("lake-manifest.json"),
            json!({"packages":packages}).to_string(),
        )?;
        dependencies(dir.path(), false)
    };
    let mut pin = json!({"type":"git","name":"example","url":"https://github.com/org/example","rev":"a".repeat(40)});
    assert_eq!(
        read(json!([pin]))?[0].publication_config()?,
        "lakefile.lean"
    );
    assert!(read(json!([pin, pin])).is_err());
    pin["url"] = json!("https://example.com/org/example");
    assert!(read(json!([pin]))?[0].publication_config().is_err());
    pin["url"] = json!("");
    assert!(read(json!([pin])).is_err());
    Ok(())
}

#[test]
fn compiled_and_editable_project_inputs_affect_identity() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path();
    fs::write(path.join("lakefile.toml"), "name = \"Test\"\n")?;
    let key = fingerprint(path)?;
    fs::write(
        path.join("lake-manifest.json"),
        r#"{"lakeDir":".lake","packagesDir":".lake/packages","packages":[]}"#,
    )?;
    fs::write(path.join("notes.md"), "irrelevant")?;
    fs::create_dir(path.join(".propolis-workspace"))?;
    fs::write(path.join(".propolis-workspace/trace.lean"), "irrelevant")?;
    assert_eq!(key, fingerprint(path)?);
    fs::write(path.join("Input.lean"), "def input := 1")?;
    let first = fingerprint(path)?;
    assert_ne!(first, key);
    fs::write(path.join("Input.lean"), "def input := 2")?;
    let second = fingerprint(path)?;
    assert_ne!(first, second);
    let build = path.join(".lake/build/lib/lean");
    fs::create_dir_all(&build)?;
    fs::write(build.join("Input.olean"), "compiled")?;
    let third = fingerprint(path)?;
    assert_ne!(second, third);
    let file = build.join("Input.olean");
    let time = fs::metadata(&file)?.modified()?;
    fs::write(&file, "replaced")?;
    fs::File::options()
        .write(true)
        .open(&file)?
        .set_modified(time)?;
    assert_ne!(
        third,
        fingerprint(path)?,
        "same-size replacement with retained time"
    );
    let third = fingerprint(path)?;
    fs::write(build.join("Input.olean.server"), "server")?;
    assert_ne!(third, fingerprint(path)?);
    Ok(())
}

#[test]
fn changed_project_cannot_start_a_queued_check() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let key = fingerprint(dir.path())?;
    fs::write(dir.path().join("Input.lean"), "def input := 1")?;
    let err = Lean::default()
        .check_with_ready(
            dir.path(),
            json!({"target":"True","draft":"trivial"}),
            &AtomicBool::new(false),
            Some(&key),
            "",
            || panic!("a stale check must not start"),
        )
        .unwrap_err();
    assert!(err.to_string().contains("changed while queued"));
    Ok(())
}

#[test]
fn project_scans_reach_the_last_byte_and_observe_cancellation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Large.olean");
    let mut data = vec![0u8; 256 * 1024];
    fs::write(&source, &data)?;
    let first = fingerprint(dir.path())?;
    *data.last_mut().unwrap() = 1;
    fs::write(source, data)?;
    assert_ne!(first, fingerprint(dir.path())?);
    let observations = Observations::default();
    assert!(observations.observe(dir.path(), &|| true).is_err());
    assert_eq!(
        observations.observe(dir.path(), &|| false)?,
        fingerprint(dir.path())?
    );
    let calls = std::cell::Cell::new(0);
    let stopped = project::fingerprint_with(dir.path(), || {
        calls.set(calls.get() + 1);
        ensure!(calls.get() < 5, "cancelled in the middle of a file");
        Ok(())
    });
    assert!(stopped.unwrap_err().to_string().contains("cancelled"));
    Ok(())
}

#[test]
fn diagnostic_changes_do_not_claim_disappearing_goals_were_proved() {
    let previous = BTreeMap::from([
        ("goals".into(), json!(["a", "b", "b"])),
        ("errors".into(), json!([{"line":1,"text":"old error"}])),
    ]);
    let current = BTreeMap::from([
        ("goals".into(), json!(["b", "c"])),
        (
            "errors".into(),
            json!([{"line":2,"text":"old error"},{"line":3,"text":"λ".repeat(500)}]),
        ),
    ]);
    let delta = diagnostic_delta("prior", &previous, &current);
    assert_eq!(delta["previousJob"], "prior");
    assert_eq!(delta["remainingGoals"], 2);
    assert_eq!(delta["addedGoals"], 1);
    assert_eq!(delta["previousGoals"], 3);
    assert_eq!(delta["removedGoals"], 2);
    assert_eq!(delta["repeatedErrors"], 1);
    assert_eq!(delta["firstNewError"], "λ".repeat(256));
    assert_eq!(delta["truncated"], true);
    let broken = diagnostic_delta(
        "prior",
        &previous,
        &BTreeMap::from([("errors".into(), json!(["parse error"]))]),
    );
    assert_eq!(broken["removedGoals"], 3);
    assert_eq!(broken["firstNewError"], "parse error");
    assert!(broken.get("closedGoals").is_none());
}

#[test]
fn invalid_inputs_cannot_silently_select_another_check() {
    for request in [
        json!({"target":42,"source":"#check Nat"}),
        json!({"target":"True","source":"#check Nat"}),
        json!({"target":"True","name":false}),
        json!({"target":"False","draft":[]}),
        json!({"source":"#check Nat\0\naxiom bad : False"}),
        json!({"target":"True","definitions":[{"id":"d","content":"def x := true"}]}),
        json!({"target":"True","helpers":[
            {"id":"d","revision":1,"version":1,"content":"def x := true"},
            {"id":"d","revision":1,"version":2,"content":"def x := true"}
        ]}),
    ] {
        assert!(Plan::new(&request, false).is_err(), "{request}");
    }
}

#[test]
fn malformed_worker_maps_are_errors() -> Result<()> {
    let mut plan = Plan::new(&json!({"target":"True"}), false)?;
    assert!(plan.annotate(&mut json!([]), "").is_err());
    let mut overflow = json!({"expected":"","origins":[[1,0,u64::MAX,2]],"errors":[{"line":2}]});
    assert!(plan.annotate(&mut overflow, "").is_err());
    let mut missing = json!({"expected":"","origins":[[1,1,1,1]],"exports":[{"line":1}]});
    assert!(plan.annotate(&mut missing, "").is_err());
    let mut overlap = json!({"expected":"","origins":[[1,0,1,2],[2,0,1,2]]});
    assert!(plan.annotate(&mut overlap, "").is_err());
    let mut excess = json!({"expected":"","origins":[[u64::MAX,0,1,1]]});
    assert!(plan.annotate(&mut excess, "").is_err());
    Ok(())
}

#[test]
fn source_lookup_respects_gaps_imports_and_empty_helpers() -> Result<()> {
    let mut plan = Plan::new(
        &json!({"target":"True","references":[{"id":"lemma","name":"lemma1","target":"True","challenge":"reference"}],"helpers":[
            {"id":"imports","revision":1,"content":"import Std"},
            {"id":"lemma","revision":3,"content":"\n\ntheorem lemma1 : True := by\n  trivial"}
        ]}),
        true,
    )?;
    let mut reply = json!({
        "expected":"","kernelReplay":true,"origins":[[1,0,1,1],[4,0,2,0],[7,1,3,2],[11,2,1,2]],
        "warnings":[{"line":1},{"line":4},{"line":8},{"line":9},{"line":12}],
        "exports":[{"line":7,"name":"lemma1","kind":"theorem"},{"line":11,"name":"PropolisGoal"}]
    });
    let mut misplaced = reply.clone();
    misplaced["exports"][0]["line"] = json!(11);
    misplaced["exports"][0]["source"] = json!("lemma");
    assert!(plan.annotate(&mut misplaced, "").is_err());
    plan.annotate(&mut reply, "")?;
    assert_eq!(
        reply["warnings"],
        json!([
            {"line":1,"source":"imports","revision":1},{"line":4},
            {"line":4,"source":"lemma","revision":3},{"line":9},{"line":2}
        ])
    );
    assert_eq!(reply["exports"], json!([{"line":1,"name":"PropolisGoal"}]));
    Ok(())
}

#[test]
fn trace_uses_only_reachable_pieces_and_keeps_pins() -> Result<()> {
    let mut proof = Plan::new(
        &json!({"target":"True","helpers":[
            {"id":"a","root":"r","revision":4,"version":2,"content":"theorem a : True := trivial"},
            {"id":"b","revision":1,"content":"theorem b : True := trivial"},
            {"id":"c","root":"r","revision":3,"version":1,"content":"theorem c : True := a"}
        ]}),
        false,
    )?;
    let mut result = json!({"expected":"","origins":[],"kernelReplay":true,
        "proofTrace":{"complete":false,"edges":[[2,0],[3,2],[3,2]]}});
    proof.annotate(&mut result, "@5")?;
    assert_eq!(result["reused"], json!(proof.pins));
    assert_eq!(
        result["proofTrace"],
        json!({
            "inputs":[proof.pins[0],proof.pins[2]],"edges":[["@5","c"],["c","a"]],"complete":false
        })
    );
    for edges in [
        json!([[4, 0]]),
        json!([[3, 4]]),
        json!([[3, 3]]),
        json!([[1, 0]]),
        json!([[3, 0], [0, 1]]),
        json!([[-1, 0]]),
        json!([[3]]),
    ] {
        assert!(
            proof
                .proof_trace(json!({"complete":true,"edges":edges}), "")
                .is_none()
        );
    }
    Ok(())
}

#[test]
fn only_replayed_theorems_can_supply_a_trace() -> Result<()> {
    for (request, replay) in [
        (json!({"target":"True"}), false),
        (json!({"target":"True","statementOnly":true}), true),
        (json!({"source":"theorem helper : True := trivial"}), true),
    ] {
        let mut result = json!({"expected":"","origins":[],"kernelReplay":replay,
            "proofTrace":{"complete":true,"edges":[]}});
        Plan::new(&request, false)?.annotate(&mut result, "")?;
        assert!(result.get("proofTrace").is_none());
    }
    Ok(())
}

#[test]
fn verdict_is_derived_from_replay_and_obligations() -> Result<()> {
    let q = json!({"target":"True","definitions":[{"root":"r","id":"d","revision":1,"content":"def x := true"}]});
    let proof = Plan::new(&q, false)?;
    assert_eq!(proof.pins[0].root.as_deref(), Some("r"));
    let statement = Plan::new(&json!({"target":"True","statementOnly":true}), false)?;
    for error in [false, true] {
        for gap in [false, true] {
            let mut result = json!({"errors":[],"gaps":[],"kernelReplay":false});
            if error {
                result["errors"] = json!(["invalid"]);
            }
            if gap {
                result["gaps"] = json!(["goal"]);
            }
            for replay in [false, true] {
                result["kernelReplay"] = json!(replay);
                if replay == (error || gap) {
                    assert!(proof.verdict(&result).is_err());
                    assert!(statement.verdict(&result).is_err());
                } else if replay {
                    assert_eq!(proof.verdict(&result)?, Verdict::Checked);
                    assert_eq!(statement.verdict(&result)?, Verdict::Valid);
                    assert!(Plan::new(&q, true)?.verdict(&result).is_err());
                } else {
                    assert_eq!(
                        proof.verdict(&result)?,
                        if error {
                            Verdict::Repair
                        } else {
                            Verdict::Open
                        }
                    );
                    assert_eq!(statement.verdict(&result)?, Verdict::Repair);
                }
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires the pinned Lean toolchain with Elan"]
fn live_lake_trace_rejects_source_changes_with_preserved_time() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path();
    let cancel = AtomicBool::new(false);
    let deadline = Deadline {
        phase: crate::process::Phase::Lean("test"),
        cancel: &cancel,
        end: Instant::now() + Duration::from_millis(DEFAULT_TIME),
    };
    fs::write(
        path.join("lakefile.toml"),
        "name = \"demo\"\n[[lean_lib]]\nname = \"Fixture\"\n",
    )?;
    let source = path.join("Fixture.lean");
    let fixture = |rhs: u32| {
        format!(
            "def Claim : Prop := 1 = {rhs}\naxiom fixtureAssumption : True\ntheorem fixtureBridge : True := fixtureAssumption\n"
        )
    };
    fs::write(&source, fixture(1))?;
    let time = fs::metadata(&source)?.modified()?;
    let lake = project::Compiler::resolve(path, &deadline)?.invoke();
    let mut build = std::process::Command::new(lake.get_program());
    build.current_dir(path).args(["build", "Fixture"]);
    process::capture(build, &deadline)?;
    let pin = json!({"target":"Claim","modules":["Fixture"],"statementOnly":true,"pin":true});
    let mut worker = Lean::default();
    let good = worker.check(path, &pin, &cancel)?;
    assert_eq!(good["importCheck"]["sourceHashesChecked"], 1, "{good}");
    // An unreferenced imported assumption is harmless, but even an unused
    // private declaration in the submitted source must pass the audit.
    let bad = worker.check(
        path,
        &json!({"source":"import Fixture\nprivate opaque hidden : True := fixtureBridge\ntheorem visible : True := trivial"}),
        &cancel,
    )?;
    assert_eq!(bad["status"], "repair", "{bad}");
    assert_eq!(bad["axioms"], json!(["fixtureAssumption"]));
    assert_eq!(bad["kernelReplay"], false);
    fs::write(&source, fixture(2))?;
    fs::File::options()
        .write(true)
        .open(&source)?
        .set_modified(time)?;
    let stale = worker.check(path, &pin, &cancel).unwrap_err();
    assert!(stale.to_string().contains("Lake build trace"), "{stale:#}");
    assert!(worker.warm.is_none());
    let missing = worker
        .check(
            path,
            &json!({"source":"import NonexistentPropolisModule"}),
            &cancel,
        )
        .unwrap_err();
    assert!(
        missing.to_string().contains("Cannot load Lean imports"),
        "{missing:#}"
    );
    assert!(worker.warm.is_none());
    Ok(())
}

#[test]
fn independent_reference_and_exact_pins() -> Result<()> {
    let def = json!({"id":"a","revision":1,"content":"def c := 1"});
    let helper = json!({"id":"b","revision":1,"content":"theorem h : True := trivial"});
    let mut request = json!({"target":"True","name":"N.M","draft":"by\n  exact h",
        "modules":["Std"],"definitions":[def,def],"helpers":[def,helper]});
    let p = Plan::new(&request, false)?;
    assert_eq!(p.pins.len(), 2);
    assert_eq!(p.payload["definitionCount"], 1);
    assert_eq!(
        p.payload["pieces"],
        json!([def["content"], helper["content"], p.local])
    );
    assert_eq!(
        p.local,
        "import Std\n\nset_option autoImplicit false in\ntheorem N.M : (True) := by\n  exact h\n"
    );
    assert_eq!(p.payload["challenge"], p.local.replace("exact h", "sorry"));
    request["palomar"] = json!(true);
    let published = Plan::new(&request, true)?;
    assert_eq!(published.payload["definitionCount"], 1);
    assert_eq!(published.payload["original"], p.payload["challenge"]);
    assert_eq!(
        published.payload["challenge"],
        published.local.replace("exact h", "sorry")
    );
    assert_eq!(
        published.payload.to_string().matches("def c := 1").count(),
        1
    );
    assert!(Plan::new(&json!({"source":"example : True := trivial","helpers":[def,{"id":"a","revision":2,"content":"def c := 1"}]}),false).is_err());
    assert!(Plan::new(&json!({"target":"True","name":"Thing\nbroken"}), false).is_err());
    assert!(
        Plan::new(
            &json!({"target":"True","modules":["Std\nopen Lean"]}),
            false
        )
        .is_err()
    );
    assert_eq!(indent("by_cases h : False"), "  by_cases h : False");
    Ok(())
}

#[test]
fn generated_theorems_preserve_target_layout_and_comments() -> Result<()> {
    for target in ["True -- note", "∀ n : Nat,\n  n = n"] {
        let plan = Plan::new(&json!({"target":target,"draft":"by\n  trivial"}), true)?;
        let signature = format!("theorem PropolisGoal : (\n{target}\n) := by\n");
        assert!(plan.local.contains(&signature));
        assert!(plan.local.ends_with("  trivial\n"));
        assert_eq!(plan.payload["definitionCount"], 0);
        assert_eq!(
            plan.payload["challenge"],
            plan.local.replace("trivial", "sorry")
        );
        assert_eq!(plan.payload["target"], target);
    }
    Ok(())
}

#[test]
fn statement_plan_uses_only_the_target_context() -> Result<()> {
    let plan = Plan::new(
        &json!({
            "statementOnly":true, "target":"Claim", "name":"A.proof", "draft":"sorry",
            "definitions":[{"id":"input","revision":3,"content":"def Claim := False"}],
            "helpers":[{"id":"helper","revision":2,"content":"theorem h : False := by sorry"}]
        }),
        false,
    )?;
    assert!(matches!(plan.subject, Subject::Statement));
    assert_eq!(plan.payload["target"], "Claim");
    assert!(plan.payload["challenge"].is_null());
    assert!(plan.payload["theorem"].is_null());
    assert_eq!(plan.payload["pieces"].as_array().unwrap().len(), 2);
    assert_eq!(json!(plan.pins), json!([{"id":"input","revision":3}]));
    assert!(plan.local.contains(": Prop := (\nClaim\n)"));
    assert!(!plan.local.contains("sorry"));
    assert!(Plan::new(&json!({"statementOnly":true,"source":"#check Nat"}), false).is_err());
    assert!(Plan::new(&json!({"statementOnly":"yes","target":"True"}), false).is_err());
    Ok(())
}

fn live_statements(check: &mut impl FnMut(Value) -> Result<Value>) -> Result<()> {
    // False statements are valid propositions, with no proof or certificate.
    let valid = check(json!({
        "statementOnly":true,"target":"∀ n : Nat, Input.pos n","modules":["Std"],
        "definitions":[{"id":"input","revision":3,"content":"module\npublic import Init\n@[expose] public def Input.pos (n : Nat) := 0 < n"}]
    }))?;
    assert_eq!(valid["status"], "valid", "{valid}");
    assert_eq!(valid["statementOnly"], true);
    assert_eq!(valid["kernelReplay"], true);
    assert_eq!(valid["exports"], json!([]));
    assert_eq!(valid["reused"][0]["id"], "input");
    assert!(valid["environment"].is_string());
    assert!(valid.get("verification").is_none());
    for target in [
        "",
        "Nat",
        "Prop",
        "x = 1",
        "∀ n : Nat,",
        "_",
        "sorry",
        "by admit",
        "sorryAx Prop true",
        "False)\ndef sneaky : Prop := (True",
        "Input.pos 1",
    ] {
        let invalid = check(json!({"statementOnly":true,"target":target}))?;
        assert_eq!(invalid["status"], "repair", "{invalid}");
        assert!(
            !invalid["errors"].as_array().unwrap().is_empty(),
            "{invalid}"
        );
        assert!(invalid.get("verification").is_none());
    }
    let broken = check(json!({
        "statementOnly":true,"target":"Claim",
        "definitions":[{"id":"partial","revision":2,"content":"def Claim : Prop := by sorry"}]
    }))?;
    assert_eq!(broken["status"], "repair", "{broken}");
    assert_eq!(broken["errors"][0]["source"], "partial", "{broken}");
    let missing = check(json!({
        "statementOnly":true,"target":"Claim",
        "helpers":[{"id":"hidden","revision":2,"content":"def Claim := True"}]
    }))?;
    assert_eq!(missing["status"], "repair", "{missing}");
    let claim = check(json!({"statementOnly":true,"pin":true,"target":"False"}))?;
    assert_eq!(claim["status"], "valid", "{claim}");
    assert_eq!(claim["environment"], valid["environment"]);
    let refutation = check(json!({"target":"¬ (False)","objective":"refutes","draft":"exact id"}))?;
    assert!(claim["objectiveHash"].is_string());
    assert_eq!(
        refutation["verification"]["objectiveHash"],
        claim["objectiveHash"]
    );
    Ok(())
}

#[test]
#[ignore = "requires the pinned Lean toolchain with Elan"]
fn live_imported_objective_survives_only_unrelated_edits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path();
    let build = |base: &str, unrelated: u32| -> Result<()> {
        fs::write(
            path.join("Fixture.lean"),
            format!(
                "def BaseClaim := {base}\ndef Unrelated := {unrelated}\ndef OriginalClaim := BaseClaim\n"
            ),
        )?;
        let deadline = Deadline {
            phase: crate::process::Phase::Lean("test"),
            cancel: &AtomicBool::new(false),
            end: Instant::now() + Duration::from_millis(DEFAULT_TIME),
        };
        let mut cmd = project::Compiler::resolve(path, &deadline)?.invoke();
        cmd.arg(format!("--root={}", path.display()))
            .args(["-o", "Fixture.olean"])
            .arg(path.join("Fixture.lean"));
        process::capture(cmd, &deadline)?;
        Ok(())
    };
    build("True", 1)?;
    let w = crate::Workspace::open(path, false)?;
    let root = w.handle(json!({
        "op":"open","objective":"Import identity","modules":["Fixture"],"formal":"OriginalClaim"
    }))?["root"]
        .clone();
    let pin = w.handle(json!({"op":"check","id":root,"revision":1,"pin":true,"waitMs":120000}))?;
    assert_eq!(pin["pinned"], true, "{pin}");
    w.handle(json!({"op":"write","proves":root,"lean":"first | trivial | rfl"}))?;
    drop(w);

    let finalize = json!({"op":"finalize","id":"@1","revision":1});
    // A new compiler still sees the old .olean until this module is rebuilt.
    // Make the time ordering explicit even on coarse filesystems.
    let source = path.join("Fixture.lean");
    fs::write(&source, "def OriginalClaim := False\n")?;
    let built = fs::metadata(path.join("Fixture.olean"))?.modified()?;
    fs::File::options()
        .write(true)
        .open(&source)?
        .set_modified(built + Duration::from_secs(5))?;
    let w = crate::Workspace::open(path, false)?;
    let error = w.handle(finalize.clone()).unwrap_err();
    assert!(
        error.to_string().contains("older than its source"),
        "{error:#}"
    );
    assert!(!path.join("dist").exists());
    drop(w);

    build("True", 2)?;
    let w = crate::Workspace::open(path, false)?;
    let done = w.handle(finalize.clone())?;
    assert!(done["verification"]["objectiveHash"].is_string());
    assert_eq!(done["verification"]["importCheck"]["sourceTimesChecked"], 1);
    assert_eq!(
        done["verification"]["importCheck"]["rebuiltFromSource"],
        false
    );
    assert_eq!(done["verification"]["objectiveStatus"], "original");
    drop(w);

    // The new definition also has a trivial proof. Catch its changed meaning.
    build("2 = 2", 2)?;
    let w = crate::Workspace::open(path, false)?;
    let error = w.handle(finalize).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("objective or one of its definitions changed"),
        "{error:#}"
    );
    Ok(())
}

#[test]
#[ignore = "requires the pinned Lean toolchain with Elan"]
fn live_revised_target_requires_explicit_acceptance_and_remains_distinct() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path();
    let w = crate::Workspace::open(path, false)?;
    let root =
        w.handle(json!({"op":"open","objective":"Initial equality","formal":"1 = 2"}))?["root"]
            .clone();
    w.handle(json!({"op":"write","id":root,"revision":1,"formal":"1 = 1"}))?;
    w.handle(json!({"op":"write","proves":{"id":root,"revision":2},"lean":"rfl"}))?;
    let error = w
        .handle(json!({"op":"check","id":"@1","revision":1}))
        .unwrap_err();
    assert!(error.to_string().contains("pin:true"), "{error:#}");
    assert!(!path.join("dist").exists());
    let pin = w.handle(json!({"op":"check","id":root,"revision":2,"pin":true,"waitMs":120000}))?;
    assert_eq!(pin["pinned"], true, "{pin}");
    drop(w);

    let w = crate::Workspace::open(path, false)?;
    let done =
        w.handle(json!({"op":"check","id":"@1","revision":1,"certify":true,"waitMs":120000}))?;
    assert_eq!(done["certified"], true, "{done}");
    let result = w.handle(json!({"op":"export","id":"@1","revision":1}))?;
    assert_eq!(result["verification"]["objectiveStatus"], "revised");
    assert_eq!(result["verification"]["objectiveRevision"], 2);
    assert_eq!(result["originalObjective"]["formal"], "1 = 2");
    assert_eq!(result["acceptedObjective"]["formal"], "1 = 1");
    assert_eq!(result["acceptedObjective"]["revision"], 2);
    let context = w.handle(json!({}))?;
    assert_eq!(context["status"], "open");
    assert_eq!(context["revised"], true);
    assert!(context["solutions"].is_null() && context["finishRequest"].is_null());
    let err = w
        .handle(json!({"op":"finalize","id":"@1","revision":1}))
        .unwrap_err();
    assert!(
        err.to_string().contains("original formal objective"),
        "{err:#}"
    );
    assert!(!path.join("dist").exists());
    Ok(())
}

#[test]
#[ignore = "requires the pinned Lean toolchain with Elan"]
fn live_lean() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path();
    fs::write(path.join("lakefile.toml"), "name = \"fixture\"\n")?;
    let mut worker = Lean::default();
    let cancel = AtomicBool::new(false);
    let mut check = |q: Value| worker.check(path, &q, &cancel);
    let timeout = check(json!({"target":"True","draft":"trivial","timeoutMs":1})).unwrap_err();
    assert!(
        format!("{timeout:#}").contains("timed out during startup"),
        "{timeout:#}"
    );
    live_statements(&mut check)?;
    // The final proof is valid. Its helper disagrees with its saved statement.
    let mismatch = check(json!({
        "target":"True","name":"lastProof","draft":"exact firstProof","mode":"certify",
        "helpers":[{"id":"@2","revision":1,"content":"theorem firstProof : True := by trivial"}],
        "references":[{"id":"@2","name":"firstProof","target":"False",
                       "challenge":"theorem firstProof : False := by sorry"}]
    }))?;
    assert_eq!(mismatch["status"], "repair", "{mismatch}");
    let ok =
        check(json!({"target":"∀ n : Nat, n = n","draft":"intro n\nrfl","name":"N.identity"}))?;
    assert_eq!(ok["status"], "checked", "{ok}");
    assert_eq!(ok["exports"][0]["name"], "N.identity");
    assert_eq!(ok["verification"]["freshReplay"], false);
    assert_eq!(ok["verification"]["kernelReplay"], true);
    assert_eq!(
        ok["proofTrace"],
        json!({"complete":true,"inputs":[],"edges":[]})
    );
    let comment = check(json!({"target":"True -- a proposition","draft":"trivial"}))?;
    assert_eq!(comment["status"], "checked", "{comment}");
    let open = check(json!({"target":"∀ n : Nat, n = n","draft":"intro n","name":"N.identity"}))?;
    assert_eq!(open["status"], "open", "{open}");
    assert!(open.get("proofTrace").is_none());
    assert!(open["goals"].to_string().contains("⊢ n = n"));
    let split = check(json!({"target":"True ∧ True","draft":"constructor"}))?;
    assert_eq!(split["goals"].as_array().unwrap().len(), 2, "{split}");
    let partial = check(json!({"target":"True ∧ True","draft":"constructor\nsorry\ntrivial"}))?;
    assert_eq!(partial["goals"].as_array().unwrap().len(), 1, "{partial}");
    assert!(partial["goals"][0].as_str().unwrap().contains("left"));
    let err = check(json!({"source":"#check N.identity"}))?;
    assert_eq!(
        err["status"], "repair",
        "declaration leaked across requests"
    );
    let fake = check(
        json!({"source":"#eval IO.println \"{\\\"status\\\":\\\"checked\\\"}\"\ntheorem fake : False := by sorry"}),
    )?;
    assert_eq!(fake["status"], "open", "{fake}");
    assert!(fake["goals"].to_string().contains("⊢ False"));
    let unsound = check(
        json!({"source":"axiom bad : False\ntheorem bridge : False := bad\ntheorem lie : False := bridge"}),
    )?;
    assert_eq!(unsound["status"], "repair", "{unsound}");
    assert!(unsound["axioms"].to_string().contains("bad"));
    let unused = check(json!({"source":"axiom hidden : True\ntheorem visible : True := trivial"}))?;
    assert_eq!(unused["status"], "repair", "{unused}");
    let shared = check(json!({
        "source":"theorem t0 : True = True := propext Iff.rfl\ntheorem t1 : True = True := t0\ntheorem t2 : True = True := t1\ntheorem t3 : True = True := t2"
    }))?;
    assert_eq!(shared["status"], "checked", "{shared}");
    assert_eq!(shared["axioms"], json!(["propext"]));
    let impostor = check(json!({"source":"prelude\naxiom propext : Prop"}))?;
    assert_eq!(impostor["status"], "repair", "{impostor}");
    for target in ["True) := by trivial\nexample : (True", "n + 1 = n + 1"] {
        let invalid = check(json!({"target":target,"draft":"first | rfl | trivial"}))?;
        assert_eq!(invalid["status"], "repair", "{invalid}");
    }
    let changed = check(
        json!({"target":"Claim","draft":"trivial","helpers":[{"id":"novel","revision":1,"content":"def Claim := True"}]}),
    )?;
    assert_eq!(
        changed["status"], "repair",
        "adding a helper cannot change the target"
    );
    let donor = json!({"id":"first","revision":3,"content":"import Std\n\nnamespace A.B\ntheorem hit : True := trivial\n"});
    let receiver = json!({"modules":["Std"],"target":"True","name":"Root.goal","draft":"exact A.B.hit","helpers":[donor]});
    let borrowed = check(receiver.clone())?;
    assert_eq!(borrowed["status"], "checked", "{borrowed}");
    assert_eq!(borrowed["exports"].as_array().unwrap().len(), 1);
    let source = borrowed["source"].as_str().unwrap();
    assert_eq!(source.matches("import Std").count(), 1);
    assert!(
        source.starts_with("import Std\n\nsection\nnamespace A.B\n"),
        "{source}"
    );
    assert!(source.ends_with("\n\nset_option autoImplicit false in\ntheorem Root.goal : (True) := by\n  exact A.B.hit\n"), "{source}");
    // The final piece references bridge, not the unrelated theorem in
    // that same helper. Only bridge's own transitive inputs belong here.
    let mut chain_request = json!({
        "target":"True","draft":"exact bridge","helpers":[
            {"id":"a","revision":2,"content":"theorem firstProof : True := trivial"},
            {"id":"b","revision":3,"content":"theorem unused : True := trivial"},
            {"id":"c","revision":4,"content":"theorem bridge : True := firstProof\ntheorem other : True := unused"}
        ]
    });
    let chain = check(chain_request.clone())?;
    // Direct checks have no workspace subject. The queue supplies the
    // saved proof ID only when checking a workspace record.
    assert_eq!(
        chain["proofTrace"],
        json!({
            "complete":true,"edges":[["","c"],["c","a"]],
            "inputs":[{"id":"a","revision":2},{"id":"c","revision":4}]
        }),
        "{chain}"
    );
    // Keep the final tactic and declaration names unchanged across edits.
    // The warm worker must trace the new body and reject a subsequent gap.
    chain_request["helpers"][2]["content"] = json!("theorem bridge : True := unused");
    let redirected = check(chain_request.clone())?;
    assert_eq!(
        redirected["proofTrace"]["edges"],
        json!([["", "c"], ["c", "b"]]),
        "{redirected}"
    );
    chain_request["helpers"][2]["content"] = json!("theorem bridge : True := by sorry");
    let gap = check(chain_request)?;
    assert_eq!(gap["status"], "open", "{gap}");
    assert_eq!(gap["gaps"][0]["source"], "c");
    assert!(gap.get("verification").is_none() && gap.get("proofTrace").is_none());
    let fault = check(
        json!({"source":"example : True := trivial","helpers":[{"id":"f","revision":2,"content":"import Std\n\ntheorem wrong : False := True.intro"}]}),
    )?;
    assert_eq!(fault["errors"][0]["source"], "f", "{fault}");
    assert_eq!(fault["errors"][0]["line"], 3);
    let module = check(json!({
        "target":"Claim",
        "definitions":[{"id":"def","revision":4,"content":"module\npublic import Init\n@[expose] public def Claim : Prop := True"}],
        "draft":"trivial",
        "helpers":[{"id":"one","revision":2,"content":"theorem stepOne : True := trivial"}]
    }))?;
    assert_eq!(module["status"], "checked", "{module}");
    assert_eq!(
        module["proofTrace"]["edges"],
        json!([["", "def"]]),
        "{module}"
    );
    let inductive = check(json!({
        "target":"∀ c : Shade, c = c", "draft":"intro c\ncases c <;> rfl",
        "definitions":[{"id":"type","revision":1,"content":"inductive Shade where\n  | light\n  | dark"}]
    }))?;
    assert_eq!(inductive["status"], "checked", "{inductive}");
    assert_eq!(inductive["proofTrace"]["complete"], true, "{inductive}");
    assert_eq!(inductive["proofTrace"]["edges"], json!([["", "type"]]));
    assert!(
        module["source"]
            .as_str()
            .unwrap()
            .contains("public section")
    );
    thread::scope(|s| {
        s.spawn(|| {
            thread::sleep(Duration::from_millis(100));
            cancel.store(true, Ordering::Release);
        });
        let e = check(json!({"source":"#eval IO.sleep 10000"})).unwrap_err();
        assert!(format!("{e:#}").contains("cancelled"));
    });
    cancel.store(false, Ordering::Release);
    let mut certify = receiver;
    certify["mode"] = json!("certify");
    let replay = check(certify)?;
    assert_eq!(replay["status"], "checked", "{replay}");
    assert_eq!(replay["verification"]["freshReplay"], true);
    assert_eq!(
        replay["proofTrace"]["edges"],
        json!([["", "first"]]),
        "{replay}"
    );
    assert_eq!(replay["proofTrace"], borrowed["proofTrace"]);
    assert_eq!(
        replay["verification"]["sourceHash"],
        borrowed["verification"]["sourceHash"]
    );
    let imported = check(json!({"source":"import Lean.Environment\n#check Lean.Environment"}))?;
    assert_eq!(imported["status"], "checked", "{imported}");
    assert_eq!(
        worker.warm.is_some(),
        std::env::var_os("LEAN_PATH").is_none()
    );
    let bare = worker.check(path, &json!({"source":"#check Lean.Environment"}), &cancel)?;
    assert_eq!(bare["status"], "repair", "imports leaked across requests");
    assert!(
        worker.warm.is_none(),
        "worker retained multiple import environments"
    );
    Ok(())
}
