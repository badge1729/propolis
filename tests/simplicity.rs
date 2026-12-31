//! Regression tests for workflows that should require no bookkeeping.
use anyhow::Result;
use propolis::Workspace;
use serde_json::json;
use tempfile::tempdir;

#[test]
fn a_sketch_is_progress_and_only_an_unconditional_root_draft_offers_to_finish() -> Result<()> {
    for memory in [false, true] {
        let dir = tempdir()?;
        let w = Workspace::open(dir.path(), memory)?;
        let opened =
            w.handle(json!({"op":"open","objective":"Every natural number equals itself"}))?;
        let root = &opened["root"];
        assert!(opened["completion"].as_str().unwrap().contains("Lean"));
        let sketch = w.handle(json!({"op":"write","proves":root,"content":"By reflexivity."}))?;
        assert_eq!(sketch["completion"], opened["completion"]);
        assert!(sketch.get("finishRequest").is_none());
        let target = json!({"id":root,"revision":2});
        w.handle(json!({"op":"write","id":root,"revision":1,"formal":"∀ n : Nat, n = n"}))?;
        w.handle(json!({"op":"write","formal":"0 = 0"}))?;
        w.handle(json!({"op":"write","proves":"@2","lean":"rfl"}))?;
        w.handle(json!({"op":"write","proves":target,"requires":["@2"],"lean":"intro h n\nrfl"}))?;
        let partial = w.handle(json!({}))?;
        assert_eq!(partial["status"], "open");
        assert!(partial["finishRequest"].is_null() && partial["solutions"].is_null());
        let draft = w.handle(json!({"op":"write","proves":target,"lean":"intro n\nrfl"}))?;
        let mut request = json!({"op":"finalize","root":root,"id":"@5","revision":1});
        if memory {
            request["op"] = json!("check");
            request["certify"] = json!(true);
        }
        if !memory {
            let guidance = draft["completion"].as_str().unwrap();
            assert!(
                guidance.contains("paper to finishRequest")
                    && guidance.contains("pdf and directory")
            );
            assert_eq!(draft["completion"], w.handle(json!({}))?["completion"]);
        }
        assert_eq!(draft["finishRequest"], request);
        assert_eq!(w.handle(json!({}))?["finishRequest"], request);
        let review = w.handle(json!({"op":"context","id":"@5","review":true}))?;
        assert!(!review.to_string().contains("finishRequest"));
        w.handle(json!({"op":"write","id":"@5","revision":1,"title":"Equality"}))?;
        assert!(w.handle(request).is_err());
        let resumed = w.handle(json!({}))?;
        assert_eq!(resumed["finishRequest"]["revision"], 2);
        assert_eq!(resumed["status"], "open");
    }
    Ok(())
}

#[test]
fn lean_edits_respect_existing_proofs_and_promote_prose() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    w.handle(json!({"op":"open","objective":"Formalize a simple identity"}))?;
    let goal = w.handle(json!({"op":"write","formal":"True"}))?;
    let links = json!([{"rel":"proves","id":goal["id"]}]);
    let proof = w.handle(json!({"op":"write","links":links,"lean":"trivial"}))?;
    assert_eq!(proof["kind"], "proof");
    let same = w.handle(json!({"op":"write","id":proof["id"],"revision":1,"lean":"trivial"}))?;
    assert_eq!(same["kind"], "proof");
    assert_eq!(same["version"], proof["version"]);
    let changed =
        w.handle(json!({"op":"write","id":proof["id"],"revision":2,"lean":"exact True.intro"}))?;
    assert_eq!(changed["links"], proof["links"]);
    assert_eq!(changed["version"], 3);

    let prose = w.handle(json!({"op":"write","links":links,"content":"Direct."}))?;
    let kept =
        w.handle(json!({"op":"write","id":prose["id"],"revision":1,"links":prose["links"]}))?;
    assert_eq!(kept["kind"], "document");
    assert_eq!(kept["links"], prose["links"]);
    let formalized =
        w.handle(json!({"op":"write","id":prose["id"],"revision":2,"lean":"trivial"}))?;
    assert_eq!(formalized["kind"], "proof");
    let note = w.handle(json!({"op":"write","content":"Alternative."}))?;
    let promoted = w.handle(
        json!({"op":"write","id":note["id"],"revision":1,"lean":"trivial","addLinks":links}),
    )?;
    assert_eq!(promoted["kind"], "proof");
    let note = w.handle(json!({"op":"write","content":"Helper."}))?;
    let declaration =
        w.handle(json!({"op":"write","id":note["id"],"revision":1,"lean":"def helper := True"}))?;
    assert_eq!(declaration["kind"], "definition");
    Ok(())
}

#[test]
fn thoughts_can_evolve_and_links_can_round_trip() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let guide = w.handle(json!({"op":"guide"}))?;
    assert_eq!(
        guide["operations"],
        json!([
            "open", "context", "search", "read", "write", "run", "check", "finalize"
        ])
    );
    assert_eq!(
        guide["kinds"],
        json!(["document", "statement", "definition", "proof", "program"])
    );
    assert!(
        w.handle(json!({"op":"write","kind":"garbage","content":"bad"}))
            .is_err()
    );
    assert_eq!(w.handle(json!({}))?["investigations"], json!([]));
    w.handle(json!({"op":"open","objective":"Prove the claim"}))?;
    let thought = w.handle(json!({"op":"write","content":"Try parity."}))?;
    assert_eq!(thought["kind"], "document");
    let change =
        w.handle(json!({"op":"write","id":thought["id"],"revision":1,"tag":"dead_end"}))?;
    assert_eq!(change["kind"], "document");
    let summary = w.handle(json!({}))?;
    assert!(summary.get("negativeFindings").is_none());
    assert_eq!(summary["notes"][0]["id"], thought["id"]);
    assert_eq!(summary["notes"][0]["tag"], "dead_end");
    let note = w.handle(json!({"op":"write","content":"Try reduction","related":["@1"]}))?;
    let got = w.handle(json!({"op":"read","id":note["id"]}))?;
    assert_eq!(got["links"][0]["version"], 1);
    let goal = w.handle(
        json!({"op":"write","id":note["id"],"revision":1,"formal":"1 = 1","links":got["links"]}),
    )?;
    assert_eq!(goal["kind"], "statement");
    assert_eq!(goal["links"], got["links"]);
    let step = w.handle(json!({
        "op":"write","content":"Reduce it",
        "proves":{"id":goal["id"],"revision":goal["revision"]}
    }))?;
    let draft = w.handle(json!({
        "op":"write","id":step["id"], "revision":1, "lean":"rfl",
        "addLinks":[{"rel":"related","id":"@1"}]
    }))?;
    assert_eq!(draft["kind"], "proof");
    assert_eq!(draft["links"][0], step["links"][0]);
    let clean = w.handle(json!({
        "op":"write","id":step["id"], "revision":2,
        "removeLinks":[{"id":"@1","rel":"related"}]
    }))?;
    assert_eq!(clean["links"], step["links"]);
    let mut forged = clean["links"].clone();
    forged[0]["version"] = json!(17);
    assert!(
        w.handle(json!({"op":"write","id":step["id"],"revision":3,"links":forged}))
            .is_err()
    );
    assert!(
        w.handle(json!({"op":"write","id":step["id"],"revision":1,"append":"stale"}))
            .is_err()
    );
    assert_eq!(
        w.handle(json!({
            "op":"search", "kind":"document","query":"parity","projectFiles":false
        }))?["total"],
        1
    );
    Ok(())
}

#[test]
fn instant_run_is_a_durable_program_with_inputs() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), false)?;
    assert!(
        w.handle(json!({"op":"run","python":"print(0)","javascript":"console.log(0)"}))
            .is_err()
    );
    w.handle(json!({"op":"open","objective":"Explore sums"}))?;
    let run = w.handle(json!({"op":"run","python":"print(4+5)"}))?;
    assert_eq!(run["kind"], "program");
    assert!(run["job"].get("epoch").is_none());
    assert!(run["result"].get("environment").is_none());
    let complete = w.handle(json!({"op":"read","id":run["id"],"detail":true}))?;
    assert!(complete["result"]["environment"]["sourceHash"].is_string());
    assert_eq!(run["result"]["output"].as_str().unwrap().trim(), "9");
    let note = w.handle(json!({"op":"write","content":"A composite sum","inputs":[run["id"]]}))?;
    let second = w.handle(json!({
        "op":"run",
        "python":"import sys,json; print(json.load(sys.stdin)[0]['content'])",
        "inputs":[note["id"]]
    }))?;
    assert_eq!(
        second["result"]["output"].as_str().unwrap().trim(),
        "A composite sum"
    );
    drop(w);
    let w = Workspace::open(dir.path(), false)?;
    let old = w.handle(json!({"op":"read","id":second["id"]}))?;
    assert_eq!(old["result"], second["result"]);
    let rerun = w.handle(json!({"op":"run","id":run["id"],"revision":1}))?;
    assert_eq!(rerun["invalidated"], json!(["@2", "@3"]));
    Ok(())
}

#[test]
fn exact_text_survives_budgeted_reads_and_many_roots() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    w.handle(json!({"op":"open","objective":"Explore exact statements"}))?;
    let text = "∃ n, n = 7\n".repeat(5000);
    let data = w.handle(json!({"op":"write","kind":"document","content":text}))?;
    let reply = w.handle(json!({"op":"read","id":data["id"],"budget":1024,"detail":false}))?;
    assert!(reply.to_string().chars().count() <= 1024);
    assert_eq!(reply["truncated"], true);
    assert_eq!(w.handle(reply["detailRequest"].clone())?["content"], text);
    let page = w.handle(json!({"op":"read","id":data["id"],"offset":1,"limit":10}))?;
    assert_eq!(
        page["text"],
        text.chars().skip(1).take(10).collect::<String>()
    );
    for i in 0..9 {
        w.handle(json!({"op":"open","objective":format!("Question {} {}",i,"x".repeat(300))}))?;
    }
    let mut q = json!({"op":"context","budget":1024});
    let mut seen = std::collections::HashSet::new();
    loop {
        let out = w.handle(q)?;
        assert!(out.to_string().chars().count() <= 1024);
        for r in out["investigations"].as_array().unwrap() {
            assert!(seen.insert(r["id"].clone()));
        }
        q = out["pageRequest"].clone();
        if q.is_null() {
            break;
        }
    }
    assert_eq!(seen.len(), 10);
    Ok(())
}

#[test]
#[ignore = "requires the pinned Lean toolchain"]
fn validate_correct_freeze_and_reuse_an_objective() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), false)?;
    // These assertions require a completed check, even on a cold Lean startup.
    let check = |mut request: serde_json::Value| {
        request["waitMs"] = json!(120_000);
        w.handle(request)
    };
    let goal =
        w.handle(json!({"op":"open","objective":"Identity","formal":"forall n : TypoNat, n = n"}))?;
    let root = &goal["root"];
    let bad = check(json!({"op":"check","id":root,"revision":1,"pin":true}))?;
    assert_eq!(bad["validation"], "repair", "{bad}");
    assert_ne!(bad["pinned"], true);
    let helper = w.handle(json!({"op":"write","lean":"def answer : Nat := 42"}))?;
    assert_eq!(helper["kind"], "definition");
    let valid = check(json!({
        "op":"write","id":root, "revision":1, "formal":"answer = 42",
        "uses":[helper["id"]], "check":true
    }))?;
    assert_eq!(valid["validation"], "valid", "{valid}");
    assert_eq!(valid["status"], "open");
    assert_eq!(valid["pinned"], false);
    let pinned = check(json!({"op":"check","id":root,"revision":2,"pin":true}))?;
    assert_eq!(pinned["pinned"], true);
    assert!(
        w.handle(json!({"op":"write","id":root,"revision":2,"formal":"True"}))
            .is_err()
    );
    let changed = w.handle(
        json!({"op":"write","id":helper["id"],"revision":1,"content":"def answer : Nat := 1"}),
    )?;
    assert!(changed.get("invalidated").is_none());
    let proof = check(
        json!({"op":"check","proves":{"id":root,"revision":2},"content":"rfl","certify":true}),
    )?;
    assert_eq!(proof["status"], "replayed", "{proof}");
    let export = json!({"op":"export","id":proof["id"],"revision":1});
    let source = w.handle(export.clone())?["source"].clone();
    assert!(source.as_str().unwrap().contains(":= 42"));
    w.handle(json!({"op":"restore","id":helper["id"],"revision":2,"fromRevision":1}))?;
    let title = w.handle(json!({"op":"write","id":root,"revision":2,"title":"Renamed"}))?;
    // The accepted revision proves answer = 42. Renaming it cannot turn
    // that result into a proof of the opening quantified statement.
    assert_eq!(title["status"], "open");
    assert_eq!(title["revised"], true);
    assert!(title["proofs"].is_null());
    let recheck = check(json!({"op":"check","id":proof["id"],"revision":1}))?;
    assert_eq!(recheck["certified"], true, "{recheck}");
    assert_eq!(source, w.handle(export.clone())?["source"]);
    drop(w);
    let w = Workspace::open(dir.path(), false)?;
    assert!(w.handle(export).is_err());
    assert_eq!(w.handle(json!({"op":"read","id":root}))?["pinned"], true);
    assert!(
        w.handle(json!({"op":"write","id":root,"revision":3,"formal":"False"}))
            .is_err()
    );
    Ok(())
}
