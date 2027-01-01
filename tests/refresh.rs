//! Rebuild a selected proof without changing the rest of the investigation.
use anyhow::Result;
use propolis::Workspace;
use serde_json::{Value, json};
use tempfile::tempdir;

fn diamond(w: &Workspace) -> Result<Value> {
    let root =
        w.handle(json!({"op":"open","objective":"Identity","formal":"True"}))?["root"].clone();
    for request in [
        json!({"op":"write","formal":"True"}),
        json!({"op":"write","name":"leaf","proves":"@1","lean":"trivial"}),
        json!({"op":"write","title":"Background"}),
        json!({"op":"write","agent":"Alice","name":"leftBranch","proves":"@1",
            "lean":"exact leaf","uses":["@2"],"related":["@3"]}),
        json!({"op":"write","name":"rightBranch","proves":"@1","lean":"exact leaf","uses":["@2"]}),
        json!({"op":"write","name":"both","proves":"@1",
            "lean":"exact And.left (And.intro leftBranch rightBranch)","uses":["@4","@5"]}),
        json!({"op":"write","name":"finishProof","proves":root,"lean":"exact both","uses":["@6"]}),
        json!({"op":"write","name":"other","proves":"@1","lean":"exact leftBranch","uses":["@4"]}),
    ] {
        w.handle(request)?;
    }
    Ok(root)
}

fn read(w: &Workspace, id: &str) -> Value {
    w.handle(json!({"op":"read","id":id})).unwrap()
}

#[test]
fn editing_one_consumer_refreshes_only_its_branch() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    diamond(&w)?;
    w.handle(json!({"op":"write","id":"@2","revision":1,"lean":"exact True.intro"}))?;
    assert_eq!(w.handle(json!({}))?["finishRequest"]["id"], "@7");
    for bad in [
        json!({"op":"write","id":"@7","revision":1,"area":"Elsewhere"}),
        json!({"op":"write","id":"@7","revision":1,"name":"invalid name"}),
        json!({"op":"write","id":"@7","revision":1,"uses":[{"id":"@6","revision":1}]}),
        json!({"op":"write","id":"@7","revision":1,"addLinks":[{"rel":"uses","id":"@7"}]}),
        json!({"op":"check","id":"@7","revision":42}),
    ] {
        assert!(w.handle(bad).is_err());
        assert_eq!(read(&w, "@4")["revision"], 1);
    }
    w.handle(json!({"op":"write","id":"@7","revision":1,"lean":"apply both","agent":"Bob"}))?;
    for id in ["@4", "@5", "@6", "@7"] {
        let updated = read(&w, id);
        assert_eq!(updated["revision"], 2);
        assert_eq!(updated["version"], 2);
        assert_eq!(updated["status"], "unchecked");
        for pin in updated["links"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|l| l["rel"] == "uses")
        {
            assert_eq!(pin["revision"], 2);
        }
        let old = w.handle(json!({"op":"read","id":id,"revision":1}))?;
        assert!(
            old["links"]
                .as_array()
                .unwrap()
                .iter()
                .all(|l| l["revision"] == 1)
        );
    }
    assert_eq!(read(&w, "@4")["agent"], "Alice");
    assert_eq!(read(&w, "@4")["links"][2]["id"], "@3");
    assert_eq!(read(&w, "@8")["status"], "stale");
    assert_eq!(read(&w, "@8")["revision"], 1);
    assert_eq!(read(&w, "@7")["agent"], "Bob");
    assert_eq!(
        w.handle(json!({"op":"write","id":"@8","revision":1,"lean":"apply leftBranch"}))?["links"]
            [1]["revision"],
        2
    );
    Ok(())
}

#[test]
fn interfaces_and_definitions_still_require_review() -> Result<()> {
    for change in [
        json!({"id":"@2","name":"anotherName"}),
        json!({"id":"@2","refutes":"@1"}),
        json!({"id":"@2","proves":"@9"}),
        json!({"id":"@2","requires":["@9"]}),
        json!({"id":"@1","formal":"False"}),
        json!({"id":"@10","lean":"def answer := 2"}),
    ] {
        let dir = tempdir()?;
        let w = Workspace::open(dir.path(), true)?;
        diamond(&w)?;
        w.handle(json!({"op":"write","formal":"True"}))?;
        w.handle(json!({"op":"write","lean":"def answer := 1"}))?;
        if change["id"] == "@10" {
            w.handle(json!({"op":"write","id":"@7","revision":1,"uses":["@6","@10"]}))?;
        }
        let mut edit = change.clone();
        edit["op"] = json!("write");
        edit["revision"] = json!(1);
        w.handle(edit)?;
        let proof = read(&w, "@7");
        assert_eq!(proof["status"], "stale");
        assert!(proof["finishRequest"].is_null());
        let err = w
            .handle(json!({"op":"check","id":"@7","revision":proof["revision"]}))
            .unwrap_err();
        assert!(err.to_string().contains("Review"), "{err}");
        assert_eq!(read(&w, "@4")["revision"], 1);
        let independent = w.handle(json!({"op":"write","id":"@7","revision":proof["revision"],
            "uses":[],"lean":"trivial"}))?;
        assert_eq!(independent["status"], "unchecked");
        assert_eq!(read(&w, "@4")["revision"], 1);
    }
    Ok(())
}

#[test]
fn reviewing_an_intermediate_helper_does_not_hide_a_changed_declaration() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    diamond(&w)?;
    w.handle(json!({"op":"write","id":"@2","revision":1,"name":"newLeaf"}))?;
    for id in ["@4", "@5"] {
        w.handle(
            json!({"op":"write","id":id,"revision":1,"lean":"exact newLeaf",
            "uses":[{"id":"@2","revision":2}]}),
        )?;
    }
    w.handle(json!({"op":"write","id":"@6","revision":1,
        "uses":[{"id":"@4","revision":2},{"id":"@5","revision":2}]}))?;
    // The immediate helper still has the same name, claim and input IDs.
    // Its transitive declarations changed since the last edit of @7.
    assert!(read(&w, "@7")["finishRequest"].is_null());
    let error = w
        .handle(json!({"op":"write","id":"@7","revision":1,"lean":"apply both"}))
        .unwrap_err()
        .to_string();
    assert!(error.contains("revision 2 of @2"), "{error}");
    assert!(error.contains("from @7 to @6"), "{error}");
    assert_eq!(read(&w, "@7")["revision"], 1);
    let updated = w.handle(json!({"op":"write","id":"@7","revision":1,
        "uses":[{"id":"@6","revision":2}]}))?;
    assert_eq!(updated["finishRequest"]["revision"], 2);
    Ok(())
}

#[test]
fn concurrent_consumers_refresh_a_shared_helper_only_once() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    diamond(&w)?;
    w.handle(json!({"op":"write","id":"@2","revision":1,"lean":"exact True.intro"}))?;
    let start = std::sync::Barrier::new(2);
    std::thread::scope(|scope| -> Result<()> {
        let other = scope.spawn(|| {
            start.wait();
            w.handle(json!({"op":"write","id":"@8","revision":1,"lean":"apply leftBranch"}))
        });
        start.wait();
        w.handle(json!({"op":"write","id":"@7","revision":1,"lean":"apply both"}))?;
        other.join().unwrap()?;
        Ok(())
    })?;
    for id in ["@4", "@5", "@6", "@7", "@8"] {
        let proof = read(&w, id);
        assert_eq!(proof["revision"], 2);
        assert_eq!(proof["status"], "unchecked");
    }
    assert_eq!(read(&w, "@7")["content"], "apply both");
    assert_eq!(read(&w, "@8")["content"], "apply leftBranch");
    Ok(())
}

#[test]
#[ignore = "requires the pinned Lean toolchain"]
fn one_fresh_replay_after_a_helper_change() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), false)?;
    let root = diamond(&w)?;
    let finish = json!({"op":"finalize","id":"@7","revision":1});
    let first = w.handle(finish.clone())?;
    // An unreadable environment must withdraw live evidence without hiding
    // the cause. Fixing the environment should restore the original verdict.
    let pin = dir.path().join("lean-toolchain");
    let frame = w.handle(json!({"op":"snapshot","compact":true}))?;
    std::fs::write(&pin, "\n")?;
    let unavailable =
        w.handle(json!({"op":"snapshot","compact":true,"pageGuard":frame["pageGuard"]}))?;
    for reply in [
        &unavailable,
        &w.handle(json!({}))?,
        &read(&w, root.as_str().unwrap()),
    ] {
        assert!(
            reply["environmentWarning"]
                .as_str()
                .unwrap_or_default()
                .contains("Invalid lean-toolchain"),
            "{reply}"
        );
        assert_ne!(reply["status"], "replayed");
    }
    assert!(
        w.handle(json!({"op":"export","id":"@7","revision":1}))
            .is_err()
    );
    let repeated =
        w.handle(json!({"op":"snapshot","compact":true,"pageGuard":unavailable["pageGuard"]}))?;
    assert_eq!(repeated["unchanged"], true);
    assert!(repeated.get("records").is_none());
    std::fs::remove_file(pin)?;
    let recovered =
        w.handle(json!({"op":"snapshot","compact":true,"pageGuard":unavailable["pageGuard"]}))?;
    assert!(recovered["environmentWarning"].is_null());
    assert_eq!(recovered["pageGuard"], frame["pageGuard"]);
    assert_eq!(read(&w, root.as_str().unwrap())["status"], "replayed");
    let source = std::fs::read_to_string(first["file"].as_str().unwrap())?;
    w.handle(json!({"op":"write","id":"@2","revision":1,"lean":"exact True.intro"}))?;
    assert_eq!(read(&w, "@7")["status"], "stale");
    assert!(
        w.handle(json!({"op":"export","id":"@7","revision":1}))
            .is_err()
    );
    let done = w.handle(finish.clone())?;
    assert_eq!(done["revision"], 2);
    assert_eq!(done["verification"]["freshReplay"], true);
    assert_eq!(done["verification"]["root"], true);
    assert_ne!(done["file"], first["file"]);
    assert_eq!(
        std::fs::read_to_string(first["file"].as_str().unwrap())?,
        source
    );
    let exported = w.handle(json!({"op":"export","id":"@7","revision":2}))?;
    assert!(
        exported["source"]
            .as_str()
            .unwrap()
            .contains("exact True.intro")
    );
    let pins = exported["inputs"].as_array().unwrap();
    assert_eq!(pins.len(), 4);
    assert!(pins.iter().all(|input| input["revision"] == 2));
    assert_eq!(read(&w, root.as_str().unwrap())["status"], "replayed");
    assert_eq!(read(&w, "@4")["status"], "unchecked");
    assert!(w.handle(finish).is_err());
    // A broken replacement must not inherit the last good certificate.
    w.handle(json!({"op":"write","id":"@2","revision":2,"lean":"sorry"}))?;
    assert!(
        w.handle(json!({"op":"finalize","id":"@7","revision":2}))
            .is_err()
    );
    assert_eq!(read(&w, root.as_str().unwrap())["status"], "open");
    assert!(
        w.handle(json!({"op":"export","id":"@7","revision":3}))
            .is_err()
    );
    Ok(())
}
