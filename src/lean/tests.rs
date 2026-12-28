use super::*;
use std::{fs, sync::atomic::Ordering, thread};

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
    fs::write(build.join("Input.olean.server"), "server")?;
    assert_ne!(third, fingerprint(path)?);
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
    let plan = Plan::new(&json!({"target":"True"}), false)?;
    assert!(plan.annotate(&mut json!([])).is_err());
    let mut overflow = json!({"expected":"","origins":[[1,0,u64::MAX,2]],"errors":[{"line":2}]});
    assert!(plan.annotate(&mut overflow).is_err());
    Ok(())
}

#[test]
fn independent_reference_and_exact_pins() -> Result<()> {
    let def = json!({"id":"a","revision":1,"content":"def c := 1"});
    let helper = json!({"id":"b","revision":1,"content":"theorem h : True := trivial"});
    let p = Plan::new(
        &json!({"target":"True","name":"N.M","draft":"by\n  exact h",
        "modules":["Std"],"definitions":[def],"helpers":[def,helper]}),
        false,
    )?;
    assert_eq!(p.pins.len(), 2);
    assert_eq!(p.payload["challenge"].as_array().unwrap().len(), 2);
    assert_eq!(
        p.local,
        "import Std\nset_option autoImplicit false in\ntheorem N.M : (\nTrue\n) := by\n  exact h"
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
fn statement_plan_uses_only_the_target_context() -> Result<()> {
    let plan = Plan::new(
        &json!({
            "statementOnly":true, "target":"Claim", "name":"A.proof", "draft":"sorry",
            "definitions":[{"id":"input","revision":3,"content":"def Claim := False"}],
            "helpers":[{"id":"helper","revision":2,"content":"theorem h : False := by sorry"}]
        }),
        false,
    )?;
    assert!(plan.name.is_none());
    assert_eq!(plan.payload["target"], "Claim");
    assert!(plan.payload["challenge"].is_null());
    assert!(plan.payload["theorem"].is_null());
    assert_eq!(plan.payload["pieces"].as_array().unwrap().len(), 2);
    assert_eq!(plan.pins, vec![json!({"id":"input","revision":3})]);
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
    let claim = check(json!({"statementOnly":true,"target":"False"}))?;
    assert_eq!(claim["status"], "valid", "{claim}");
    assert_eq!(claim["environment"], valid["environment"]);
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
    live_statements(&mut check)?;
    let ok =
        check(json!({"target":"∀ n : Nat, n = n","draft":"intro n\nrfl","name":"N.identity"}))?;
    assert_eq!(ok["status"], "checked", "{ok}");
    assert_eq!(ok["exports"][0]["name"], "N.identity");
    assert_eq!(ok["verification"]["freshReplay"], false);
    assert_eq!(ok["verification"]["kernelReplay"], true);
    let open = check(json!({"target":"∀ n : Nat, n = n","draft":"intro n","name":"N.identity"}))?;
    assert_eq!(open["status"], "open", "{open}");
    assert!(open["goals"].to_string().contains("⊢ n = n"));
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
    let donor = json!({"id":"first","revision":3,"content":"import Std\nnamespace A.B\ntheorem hit : True := trivial"});
    let receiver = json!({"modules":["Std"],"target":"True","name":"Root.goal","draft":"exact A.B.hit","helpers":[donor]});
    let borrowed = check(receiver.clone())?;
    assert_eq!(borrowed["status"], "checked", "{borrowed}");
    assert_eq!(borrowed["exports"].as_array().unwrap().len(), 1);
    assert_eq!(
        borrowed["source"]
            .as_str()
            .unwrap()
            .matches("import Std")
            .count(),
        1
    );
    let fault = check(
        json!({"source":"example : True := trivial","helpers":[{"id":"f","revision":2,"content":"import Std\ntheorem wrong : False := True.intro"}]}),
    )?;
    assert_eq!(fault["errors"][0]["source"], "f", "{fault}");
    assert_eq!(fault["errors"][0]["line"], 2);
    let module = check(json!({
        "target":"Claim",
        "definitions":[{"id":"def","revision":4,"content":"module\npublic import Init\n@[expose] public def Claim : Prop := True"}],
        "draft":"trivial",
        "helpers":[{"id":"one","revision":2,"content":"theorem stepOne : True := trivial"}]
    }))?;
    assert_eq!(module["status"], "checked", "{module}");
    let inductive = check(json!({
        "target":"∀ c : Shade, c = c", "draft":"intro c\nrfl",
        "definitions":[{"id":"type","revision":1,"content":"inductive Shade where\n  | light\n  | dark"}]
    }))?;
    assert_eq!(inductive["status"], "checked", "{inductive}");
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
        replay["verification"]["sourceHash"],
        borrowed["verification"]["sourceHash"]
    );
    Ok(())
}
