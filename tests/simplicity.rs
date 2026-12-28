//! Regression tests for workflows that should require no bookkeeping.
use anyhow::Result;
use propolis::Workspace;
use serde_json::json;
use tempfile::tempdir;

#[test]
fn lean_edits_respect_existing_proofs_and_prose_roles() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let goal = w.handle(json!({"op":"write","formal":"True"}))?;
    let links = json!([{"rel":"proves","id":goal["id"]}]);
    let proof = w.handle(json!({"op":"write","links":links,"content":"trivial"}))?;
    assert_eq!(proof["kind"], "proof");
    let same = w.handle(json!({"op":"edit","id":proof["id"],"revision":1,"lean":"trivial"}))?;
    assert_eq!(same["kind"], "proof");
    assert_eq!(same["version"], proof["version"]);
    let changed =
        w.handle(json!({"op":"edit","id":proof["id"],"revision":2,"lean":"exact True.intro"}))?;
    assert_eq!(changed["links"], proof["links"]);
    assert_eq!(changed["version"], 3);

    let prose =
        w.handle(json!({"op":"write","role":"argument","links":links,"content":"Direct."}))?;
    let kept =
        w.handle(json!({"op":"edit","id":prose["id"],"revision":1,"links":prose["links"]}))?;
    assert_eq!(kept["role"], "argument");
    let formalized =
        w.handle(json!({"op":"edit","id":prose["id"],"revision":2,"lean":"trivial"}))?;
    assert_eq!(formalized["kind"], "proof");
    let note = w.handle(json!({"op":"write","content":"Alternative."}))?;
    let promoted = w.handle(
        json!({"op":"edit","id":note["id"],"revision":1,"lean":"trivial","addLinks":links}),
    )?;
    assert_eq!(promoted["kind"], "proof");
    let note = w.handle(json!({"op":"write","content":"Helper."}))?;
    let declaration =
        w.handle(json!({"op":"edit","id":note["id"],"revision":1,"lean":"def helper := True"}))?;
    assert_eq!(declaration["role"], "definition");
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
            "context", "search", "read", "write", "edit", "run", "check", "export"
        ])
    );
    assert_eq!(
        guide["kinds"],
        json!(["document", "statement", "proof", "program", "artifact"])
    );
    assert!(
        w.handle(json!({"op":"write","role":"garbage","content":"bad"}))
            .is_err()
    );
    assert_eq!(w.handle(json!({}))?["investigations"], json!([]));
    let thought = w.handle(json!({"op":"write","content":"Try parity."}))?;
    assert_eq!(thought["kind"], "document");
    let change = w.handle(
        json!({"op":"edit","id":thought["id"],"revision":1,"role":"approach","tag":"dead_end"}),
    )?;
    assert_eq!(change["role"], "approach");
    assert_eq!(
        w.handle(json!({}))?["negativeFindings"][0]["id"],
        thought["id"]
    );
    let note = w.handle(
        json!({"op":"write","role":"observation","content":"Try reduction","related":["@1"]}),
    )?;
    let got = w.handle(json!({"op":"read","id":note["id"]}))?;
    assert_eq!(got["links"][0]["version"], 1);
    let goal = w.handle(
        json!({"op":"edit","id":note["id"],"revision":1,"formal":"1 = 1","links":got["links"]}),
    )?;
    assert_eq!(goal["kind"], "statement");
    assert_eq!(goal["links"], got["links"]);
    let step = w.handle(
        json!({"op":"write","content":"Reduce it","role":"argument","proves":goal["id"]}),
    )?;
    let draft = w.handle(json!({
        "op":"edit","id":step["id"], "revision":1, "kind":"proof", "content":"rfl",
        "addLinks":[{"rel":"inspired_by","id":"@1"}]
    }))?;
    assert_eq!(draft["kind"], "proof");
    assert_eq!(draft["links"][0], step["links"][0]);
    let clean = w.handle(json!({
        "op":"edit","id":step["id"], "revision":2,
        "removeLinks":[{"id":"@1","rel":"inspired_by"}]
    }))?;
    assert_eq!(clean["links"], step["links"]);
    let mut forged = clean["links"].clone();
    forged[0]["version"] = json!(17);
    assert!(
        w.handle(json!({"op":"edit","id":step["id"],"revision":3,"links":forged}))
            .is_err()
    );
    assert!(
        w.handle(json!({"op":"edit","id":step["id"],"revision":1,"append":"stale"}))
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
    let text = "∃ n, n = 7\n".repeat(5000);
    let data = w.handle(json!({"op":"write","kind":"artifact","content":text}))?;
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
        w.handle(json!({"op":"write","objective":format!("Question {} {}",i,"x".repeat(300))}))?;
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
    let goal = w.handle(
        json!({"op":"write","objective":"Identity","formal":"forall n : TypoNat, n = n"}),
    )?;
    let root = &goal["id"];
    let bad = w.handle(json!({"op":"check","id":root,"revision":1,"pin":true}))?;
    assert_eq!(bad["validation"], "repair", "{bad}");
    assert_ne!(bad["pinned"], true);
    let helper = w.handle(json!({"op":"write","lean":"def answer : Nat := 42"}))?;
    assert_eq!(helper["kind"], "document");
    let valid = w.handle(json!({
        "op":"edit","id":root, "revision":1, "formal":"answer = 42",
        "uses":[helper["id"]], "check":true
    }))?;
    assert_eq!(valid["validation"], "valid", "{valid}");
    assert_eq!(valid["status"], "open");
    assert_eq!(valid["pinned"], false);
    let pinned = w.handle(json!({"op":"check","id":root,"revision":2,"pin":true}))?;
    assert_eq!(pinned["pinned"], true);
    assert!(
        w.handle(json!({"op":"edit","id":root,"revision":2,"formal":"True"}))
            .is_err()
    );
    let changed = w.handle(
        json!({"op":"edit","id":helper["id"],"revision":1,"content":"def answer : Nat := 1"}),
    )?;
    assert!(changed.get("invalidated").is_none());
    let proof = w.handle(json!({"op":"check","proves":root,"content":"rfl","certify":true}))?;
    assert_eq!(proof["status"], "replayed", "{proof}");
    let export = json!({"op":"export","id":proof["id"],"revision":1});
    let source = w.handle(export.clone())?["source"].clone();
    assert!(source.as_str().unwrap().contains(":= 42"));
    w.handle(json!({"op":"restore","id":helper["id"],"revision":2,"fromRevision":1}))?;
    let title = w.handle(json!({"op":"edit","id":root,"revision":2,"title":"Renamed"}))?;
    assert_eq!(title["status"], "replayed");
    let recheck = w.handle(json!({"op":"check","id":proof["id"],"revision":1}))?;
    assert_eq!(recheck["certified"], true, "{recheck}");
    assert_eq!(source, w.handle(export.clone())?["source"]);
    drop(w);
    let w = Workspace::open(dir.path(), false)?;
    assert!(w.handle(export).is_err());
    assert_eq!(w.handle(json!({"op":"read","id":root}))?["pinned"], true);
    assert!(
        w.handle(json!({"op":"edit","id":root,"revision":3,"formal":"False"}))
            .is_err()
    );
    Ok(())
}
