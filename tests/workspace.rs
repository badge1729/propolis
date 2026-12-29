use anyhow::Result;
use propolis::Workspace;
use serde_json::json;
use std::{fs, sync::Barrier, thread};
use tempfile::tempdir;

#[test]
fn versioned_links_and_research_cycles_survive_recovery() -> Result<()> {
    let tmp = tempdir()?;
    let w = Workspace::open(tmp.path(), false)?;
    assert!(Workspace::open(tmp.path(), false).is_err());
    let root = w.handle(json!({"op":"start","title":"Structure","agent":"lead"}))?["root"].clone();
    let edit = |id: &str, revision: i64, content: &str| {
        w.handle(json!({"op":"edit","id":id,"revision":revision,"content":content}))
    };
    let note = w.handle(
        json!({"op":"create","kind":"observation","content":"Finite sample","tag":"negative"}),
    )?;
    let a = w.handle(json!({
        "op":"create", "kind":"definition", "title":"Definition", "content":"def x := 3",
        "links":[{"rel":"inspired_by","id":note["id"]}]
    }))?;
    let b = w.handle(json!({
        "op":"create", "kind":"definition", "content":"def y := x",
        "links":[{"rel":"uses","id":a["id"]}]
    }))?;
    w.handle(json!({
        "op":"create", "kind":"definition", "content":"def z := y",
        "links":[{"rel":"uses","id":b["id"]}]
    }))?;
    let feedback = w.handle(
        json!({"op":"edit","id":"@1","revision":1,"links":[{"rel":"related","id":"@2"}]}),
    )?;
    assert_eq!(feedback["version"], 1);
    edit("@1", 2, "Changed sample")?;
    let rename =
        w.handle(json!({"op":"edit","id":"@2","revision":1,"title":"A different title"}))?;
    assert_eq!(rename["version"], 1);
    assert!(edit("@2", 1, "Oops").is_err());
    assert!(
        w.handle(json!({"op":"edit","id":"@2","revision":2,"links":[{"rel":"uses","id":"@4"}]}))
            .is_err()
    );
    let changed = edit("@2", 2, "def x := 4")?;
    assert_eq!(changed["invalidated"], json!(["@3", "@4"]));
    assert!(edit("@3", 1, "def y := x").is_err());
    assert!(
        w.handle(json!({
            "op":"edit","id":"@3", "revision":1,
            "links":[{"rel":"uses","id":"@2", "revision":1}]
        }))
        .is_err()
    );
    let text = "Δ".repeat(25000);
    w.handle(json!({"op":"create","kind":"artifact","title":"Dataset","content":text}))?;
    let log = w.handle(json!({"op":"events"}))?;
    drop(w);
    let w = Workspace::open(tmp.path(), false)?;
    let record = w.handle(json!({"op":"read","id":"@4"}))?;
    assert_eq!(record["status"], "stale");
    assert_eq!(record["root"], root);
    assert_eq!(
        w.handle(json!({"op":"read","id":"@5","detail":true}))?["content"],
        text
    );
    assert_eq!(
        w.handle(json!({"op":"read","id":"@2","revision":2}))?["content"],
        "def x := 3"
    );
    assert_eq!(
        w.handle(json!({"op":"events","since":log["cursor"]}))?["events"],
        json!([])
    );
    let restored = w.handle(json!({"op":"restore","id":"@2","revision":3,"fromRevision":1}))?;
    assert_eq!(restored["content"], "def x := 3");
    assert_eq!(restored["revision"], 4);
    assert_eq!(w.handle(json!({"op":"history","id":"@2"}))?["total"], 4);
    rusqlite::Connection::open(tmp.path().join(".propolis/workspace.sqlite3"))?
        .execute("UPDATE attachments SET bytes=?1", [b"invalid".as_slice()])?;
    // An unrelated corrupt blob cannot prevent reading this small note.
    assert_eq!(
        w.handle(json!({"op":"read","id":"@1"}))?["content"],
        "Changed sample"
    );
    assert!(w.handle(json!({"op":"read","id":"@5"})).is_err());
    Ok(())
}

#[test]
fn collaboration_conflicts_and_isolation() -> Result<()> {
    let temp = tempdir()?;
    let w = Workspace::open(temp.path(), true)?;
    let problem = w.handle(json!({"op":"start","title":"One","formal":"True"}))?;
    let root = problem["root"].clone();
    w.handle(json!({"op":"create","kind":"approach","content":"Explore"}))?;
    let barrier = Barrier::new(8);
    thread::scope(|scope| {
        let clients = (0..8)
            .map(|i| {
                let workspace = &w;
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    workspace.handle(json!({
                        "op":"edit", "id":"@1", "revision":1,
                        "agent":i.to_string(), "content":format!("worker {i}")
                    }))
                })
            })
            .collect::<Vec<_>>();
        assert_eq!(
            clients
                .into_iter()
                .filter_map(|h| h.join().unwrap().ok())
                .count(),
            1
        );
    });
    // This target is an unchecked draft. It remains editable until pinned.
    assert_eq!(
        w.handle(json!({"op":"edit","id":root,"revision":1,"formal":"False"}))?["revision"],
        2
    );
    assert!(
        w.handle(json!({"op":"edit","id":root,"revision":1,"formal":"True"}))
            .is_err()
    );
    w.handle(json!({"op":"start","title":"Two"}))?;
    assert!(
        w.handle(json!({"op":"create","kind":"note","content":"ambiguous"}))
            .is_err()
    );
    assert_eq!(
        w.handle(json!({"op":"read","root":root,"id":"@1"}))?["revision"],
        2
    );
    assert!(
        w.handle(json!({"op":"library","query":"worker"}))?["total"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(
        w.handle(json!({"op":"snapshot","root":root}))?["format"],
        "propolis/4"
    );
    assert_eq!(fs::read_dir(temp.path())?.count(), 0);
    Ok(())
}

#[test]
fn relabelling_a_running_experiment_does_not_rewrite_its_submitter() -> Result<()> {
    let dir = tempdir()?;
    let ws = Workspace::open(dir.path(), false)?;
    ws.handle(json!({"op":"open","objective":"Two contributors"}))?;
    thread::scope(|threads| -> Result<()> {
        let submitted = threads.spawn(|| ws.handle(json!({
            "op":"run","agent":"first","title":"Original","waitMs":30000,"timeoutMs":15000,
            "python":"from pathlib import Path\nimport time\nwhile not Path('continue').exists(): time.sleep(0.01)\nprint(17)"
        })));
        let mut query = json!({"op":"events","since":0,"waitMs":5000});
        loop {
            let page = ws.handle(query)?;
            let events = page["events"].as_array().unwrap();
            if events.iter().any(|e| e["kind"] == "job") {
                break;
            }
            assert!(!events.is_empty(), "The job was never queued");
            query = page["nextRequest"].clone();
        }
        let edited = ws.handle(json!({"op":"write","agent":"second","id":"@1",
            "revision":1,"title":"Revised label"}))?;
        fs::write(dir.path().join("continue"), "")?;
        let reply = submitted.join().unwrap()?;
        assert_eq!(reply["status"], "finished", "{reply}");
        assert_eq!(reply["revision"], 1);
        assert_eq!(reply["title"], "Original");
        assert_eq!(reply["agent"], "first");
        let current = ws.handle(json!({"op":"read","id":"@1"}))?;
        assert_eq!(current["revision"], 2);
        assert_eq!(current["title"], edited["title"]);
        assert_eq!(current["agent"], "second");
        assert_eq!(current["job"]["id"], reply["job"]["id"]);
        assert_eq!(current["job"]["revision"], 1);
        assert_eq!(current["job"]["agent"], "first");
        Ok(())
    })
}

#[test]
fn jobs_and_cancellation() -> Result<()> {
    let temp = tempdir()?;
    let w = Workspace::open(temp.path(), false)?;
    w.handle(json!({"op":"start","title":"Programs"}))?;
    w.handle(json!({"op":"create","kind":"note","content":"α"}))?;
    w.handle(json!({
        "op":"create", "kind":"experiment", "title":"Input", "language":"python",
        "content":"import json,sys;print(json.load(sys.stdin)[0]['content'])",
        "links":[{"id":"@1","rel":"input"}]
    }))?;
    assert!(
        w.handle(json!({
            "op":"create", "kind":"observation", "content":"Too soon",
            "links":[{"rel":"input","id":"@2"}]
        }))
        .is_err()
    );
    let run = w.handle(json!({"op":"run","id":"@2","revision":1}))?;
    assert_eq!(run["status"], "finished", "{run}");
    assert_eq!(run["result"]["output"].as_str().unwrap().trim(), "α");
    let prior = run["job"]["id"].clone();
    w.handle(json!({
        "op":"create", "kind":"observation", "content":"Evidence",
        "links":[{"rel":"input","id":"@2"}]
    }))?;
    let rerun = w.handle(json!({"op":"run","id":"@2","revision":1}))?;
    assert_eq!(rerun["invalidated"], json!(["@3"]));
    w.handle(json!({
        "op":"create", "kind":"experiment", "language":"python", "title":"Sleep",
        "content":"import time; time.sleep(30)"
    }))?;
    let pending = w.handle(json!({"op":"run","id":"@4","revision":1,"wait":false}))?;
    w.handle(json!({"op":"cancel","job":pending["job"]["id"]}))?;
    let result = w.handle(pending["next"].clone())?;
    assert_eq!(result["status"], "cancelled");
    drop(w);
    let w = Workspace::open(temp.path(), false)?;
    let job = w.handle(json!({"op":"job","job":prior,"detail":true}))?;
    assert_eq!(job["request"]["inputs"][0]["content"], "α");
    assert_eq!(
        w.handle(json!({"op":"jobs"}))?["jobs"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    Ok(())
}

#[test]
fn changed_inputs_stop_running_and_queued_experiments() -> Result<()> {
    let tmp = tempdir()?;
    let w = Workspace::open(tmp.path(), false)?;
    w.handle(json!({"op":"start","title":"Supersession"}))?;
    w.handle(json!({"op":"create","kind":"note","content":"Original data"}))?;
    let mut requests = Vec::new();
    for i in 2..=4 {
        let record = w.handle(
            json!({"op":"create","kind":"experiment","language":"python",
            "content":"import time; time.sleep(30)","links":[{"id":"@1","rel":"input"}]}),
        )?;
        let job = w.handle(json!({"op":"run","id":record["id"],"revision":1,"wait":false}))?;
        assert_eq!(job["id"], format!("@{i}"));
        requests.push(job["next"].clone());
    }
    let changed = w.handle(json!({"op":"edit","id":"@1","revision":1,"content":"Updated data"}))?;
    assert_eq!(changed["invalidated"], json!(["@2", "@3", "@4"]));
    for mut q in requests {
        q["waitMs"] = json!(5000);
        assert_eq!(w.handle(q)?["status"], "superseded");
    }
    assert!(!w.busy());
    Ok(())
}

#[test]
#[ignore = "requires the pinned Lean toolchain"]
fn live_from_research_to_certification() -> Result<()> {
    let tmp = tempdir()?;
    let w = Workspace::open(tmp.path(), false)?;
    // A check can outlive the first reply. Follow the job Propolis returned
    // and verify that the proof we inspect still belongs to that job.
    let check = |request| -> Result<serde_json::Value> {
        let reply = w.handle(request)?;
        let Some(mut next) = reply.get("next").cloned() else {
            return Ok(reply);
        };
        next["waitMs"] = json!(120_000);
        let job = w.handle(next)?;
        assert!(job.get("next").is_none(), "Check did not finish: {job}");
        let proof = w.handle(json!({"op":"read","id":reply["id"]}))?;
        assert_eq!(proof["job"]["id"], reply["job"]["id"], "{proof}");
        Ok(proof)
    };
    let root = w.handle(json!({"op":"start","title":"Identity","formal":"True"}))?["root"].clone();
    w.handle(json!({
        "op":"create", "kind":"experiment", "language":"python", "title":"Experiment",
        "content":"print(1)"
    }))?;
    w.handle(json!({"op":"create","kind":"statement","title":"Lemma","formal":"1 = 1"}))?;
    let conditional = check(json!({
        "op":"create", "kind":"proof", "title":"Reduction",
        "links":[{"id":root,"rel":"proves"},{"id":"@2","rel":"requires"}],
        "content":"intro h\ntrivial", "check":true
    }))?;
    assert_eq!(conditional["status"], "conditional", "{conditional}");
    assert_eq!(conditional["check"]["verification"]["root"], false);
    assert_eq!(w.handle(json!({"op":"read","id":root}))?["status"], "open");
    let proof = check(json!({
        "op":"create", "kind":"proof", "title":"Equality", "agent":"helper",
        "name":"Aux.eq",
        "links":[{"id":"@2","rel":"proves"},{"id":"@1","rel":"inspired_by"}],
        "content":"rfl", "check":true
    }))?;
    assert_eq!(proof["status"], "replayed", "{proof}");
    let renamed_goal =
        w.handle(json!({"op":"edit","id":root,"revision":1,"title":"Identity revisited"}))?;
    assert_eq!(renamed_goal["version"], 1);
    let result = check(json!({
        "op":"check","proves":root,"uses":["@3","@4"],
        "lean":format!("exact {} Aux.eq",conditional["name"].as_str().unwrap())
    }))?;
    assert_eq!(result["status"], "replayed", "{result}");
    assert!(
        w.handle(json!({"op":"edit","id":root,"revision":2,"formal":"False"}))
            .is_err()
    );
    let export = json!({"op":"export","id":"@5","revision":1});
    assert!(w.handle(export.clone()).is_err());
    let checked = check(json!({"op":"certify","id":"@5","revision":1,"wait":false}))?;
    assert_eq!(
        checked["check"]["verification"]["freshReplay"], true,
        "{checked}"
    );
    assert_eq!(checked["check"]["verification"]["root"], true);
    let source = w.handle(export.clone())?;
    w.handle(json!({"op":"edit","id":"@1","revision":1,"title":"Renamed script"}))?;
    let renamed = w.handle(json!({"op":"edit","id":"@4","revision":1,"title":"Renamed proof"}))?;
    assert_eq!(renamed["status"], "replayed");
    assert_eq!(renamed["version"], 1);
    assert_eq!(w.handle(export.clone())?["source"], source["source"]);
    w.handle(json!({"op":"edit","id":"@1","revision":2,"content":"print(2)"}))?;
    assert_eq!(w.handle(export.clone())?["source"], source["source"]);
    let page = w.handle(json!({"op":"read","id":"@4","field":"source","limit":13}))?;
    assert_eq!(page["pageRequest"]["job"], proof["job"]["id"]);
    let unfinished =
        check(json!({"op":"edit","id":"@4","revision":2,"content":"sorry","check":true}))?;
    assert_ne!(unfinished["status"], "replayed");
    let prior = w.handle(page["pageRequest"].clone())?;
    assert_eq!(prior["status"], "historical");
    assert_eq!(prior["offset"], 13);
    let old = w.handle(json!({"op":"read","id":"@4","revision":2,"detail":true}))?;
    assert!(old["check"]["source"].is_string());
    assert!(old["check"].get("verification").is_none());
    assert!(w.handle(export.clone()).is_err());
    assert_eq!(w.handle(json!({"op":"read","id":"@5"}))?["status"], "stale");
    let alternative = check(json!({
        "op":"create", "kind":"proof",
        "links":[{"rel":"proves","id":root}], "content":"trivial", "check":true
    }))?;
    assert_eq!(alternative["status"], "replayed");
    let goal = w.handle(json!({"op":"read","id":root}))?;
    assert_eq!(goal["status"], "open");
    assert!(goal["proofs"].is_null());
    assert_eq!(w.handle(json!({}))?["finishRequest"]["id"], "@6");
    let claim = w.handle(json!({"op":"create","kind":"statement","formal":"False"}))?;
    let refutation = check(json!({
        "op":"create", "kind":"proof",
        "links":[{"id":claim["id"],"rel":"refutes"}], "content":"exact id", "check":true
    }))?;
    assert_eq!(refutation["status"], "refuted", "{refutation}");
    assert_eq!(refutation["check"]["verification"]["root"], false);
    assert_eq!(
        w.handle(json!({"op":"read","id":claim["id"]}))?["status"],
        "refuted"
    );
    fs::write(
        tmp.path().join("Extra.lean"),
        "example : True := by trivial",
    )?;
    assert_eq!(w.handle(json!({"op":"read","id":root}))?["status"], "open");
    drop(w);
    let w = Workspace::open(tmp.path(), false)?;
    assert_eq!(
        w.handle(json!({"op":"read","id":"@3"}))?["previouslyChecked"],
        true
    );
    assert_eq!(w.handle(json!({"op":"read","id":root}))?["status"], "open");
    Ok(())
}
