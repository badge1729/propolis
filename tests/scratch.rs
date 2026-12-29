//! Scratch attempts are ordinary, cancellable jobs with no saved record.
use anyhow::Result;
use propolis::Workspace;
use serde_json::{Value, json};
use tempfile::tempdir;

#[test]
fn scratch_outputs_are_bounded_with_recoverable_receipts() -> Result<()> {
    let tmp = tempdir()?;
    let w = Workspace::open(tmp.path(), false)?;
    w.handle(json!({"op":"open","objective":"Scratch programs"}))?;
    let run = w.handle(json!({
        "op":"run", "scratch":true, "python":"print(('\"α\\n') * 5000)",
        "waitMs":120000
    }))?;
    assert_eq!(run["scratch"], true);
    assert_eq!(run["status"], "finished", "{run}");
    assert!(run.get("id").is_none() && run.get("revision").is_none());
    assert_eq!(run["result"]["evidence"], "experimental");
    assert!(run["result"]["output"].as_str().unwrap().starts_with("\"α"));
    assert_eq!(run["truncated"], true);
    assert!(run.to_string().chars().count() <= 4096);
    let note = w.handle(json!({"op":"write","content":"First saved result"}))?;
    assert_eq!(note["id"], "@1");
    drop(w);
    let w = Workspace::open(tmp.path(), false)?;
    let receipt = w.handle(run["detailRequest"].clone())?;
    assert_eq!(receipt["id"], run["job"]["id"]);
    assert_eq!(receipt["scratch"], true);
    assert_eq!(
        receipt["result"]["output"]
            .as_str()
            .unwrap()
            .matches('α')
            .count(),
        5000
    );
    Ok(())
}

#[test]
fn scoped_results_retain_the_question_and_trial_across_waits_and_restart() -> Result<()> {
    let dir = tempdir()?;
    let ws = Workspace::open(dir.path(), false)?;
    let question = "Does squaring strictly increase every natural number?";
    let root = ws.handle(json!({"op":"open","objective":question}))?["root"].clone();
    let mut ids = vec![];
    for scratch in [true, false] {
        let job = ws.handle(json!({"op":"run","scratch":scratch,"wait":false,
            "inputs":[{"root":root,"id":root,"revision":1}],"agent":"checker",
            "scope":"n=1 only","witness":{"n":1},
            "python":"import json,sys\nprint(json.load(sys.stdin)[0]['content'])"}))?;
        let id = &job["job"]["id"];
        let result = ws.handle(json!({"op":"job","root":root,"job":id,"wait":true}))?;
        assert_eq!(result["scope"], "n=1 only");
        assert_eq!(result["witness"], json!({"n":1}));
        assert_eq!(result["agent"], "checker");
        assert_eq!(
            result["result"]["output"].as_str().unwrap().trim(),
            question
        );
        assert!(result.get("request").is_none());
        ids.push(id.clone());
    }
    let standalone = ws.handle(json!({"op":"run","scratch":true,
        "scope":"n=3 only","python":"print(9)"}))?;
    assert_eq!(standalone["scope"], "n=3 only");
    drop(ws);
    let ws = Workspace::open(dir.path(), false)?;
    for id in ids {
        let receipt = ws.handle(json!({"op":"job","root":root,"job":id,"detail":true}))?;
        assert_eq!(receipt["scope"], "n=1 only");
        assert_eq!(receipt["witness"], json!({"n":1}));
        assert_eq!(receipt["request"]["inputs"][0]["content"], question);
        assert_eq!(receipt["request"]["inputs"][0]["root"], root);
        if receipt["scratch"] == true {
            assert_eq!(receipt["pins"][0]["root"], root);
            let other = ws.handle(json!({"op":"open","objective":"Other"}))?["root"].clone();
            let pin = &receipt["pins"][0];
            let attempt = json!({"op":"write","root":other,"content":"Unrelated","links":[pin]});
            assert!(ws.handle(attempt).is_err());
        }
    }
    Ok(())
}

#[test]
fn deferred_results_page_the_same_job_and_honor_the_investigation() -> Result<()> {
    let tmp = tempdir()?;
    let w = Workspace::open(tmp.path(), false)?;
    let a = w.handle(json!({"op":"open","objective":"A"}))?["root"].clone();
    let b = w.handle(json!({"op":"open","objective":"B"}))?["root"].clone();
    for scratch in [true, false] {
        let pending = w.handle(json!({"op":"run","root":b,"scratch":scratch,"wait":false,
            "python":"import time; time.sleep(.25); print('x' * 18000)"}))?;
        let id = &pending["job"]["id"];
        for op in ["cancel", "job"] {
            assert!(w.handle(json!({"op":op,"root":a,"job":id})).is_err());
        }
        assert_eq!(pending["next"]["root"], b);
        let mut next = pending["next"].clone();
        next["budget"] = json!(1024);
        let mut result = w.handle(next)?;
        assert_eq!(result["status"], "finished", "{result}");
        let mut output = result["result"]["output"].as_str().unwrap_or("").to_owned();
        while let Some(page) = result.get("pageRequest") {
            assert_eq!(page["root"], b);
            assert_eq!(page["job"], *id);
            assert!(result.to_string().chars().count() <= 1024);
            result = w.handle(page.clone())?;
            output.push_str(result["text"].as_str().unwrap());
        }
        assert_eq!(output.trim_end().len(), 18000);
        assert_eq!(output.trim_end(), "x".repeat(18000));
    }
    Ok(())
}

#[test]
fn pending_scratch_runs_can_be_cancelled_or_superseded() -> Result<()> {
    let tmp = tempdir()?;
    let w = Workspace::open(tmp.path(), true)?;
    w.handle(json!({"op":"open","objective":"Scratch cancellation"}))?;
    w.handle(json!({"op":"write","content":"Experiment input"}))?;
    let mut request = json!({
        "op":"run","scratch":true, "python":"import time; time.sleep(30)",
        "inputs":["@1"], "waitMs":0
    });
    let first = w.handle(request.clone())?;
    assert_eq!(first["status"], "pending", "{first}");
    assert_eq!(first["next"]["job"], first["job"]["id"]);
    w.handle(json!({"op":"cancel","job":first["job"]["id"]}))?;
    assert_eq!(w.handle(first["next"].clone())?["status"], "cancelled");
    request.as_object_mut().unwrap().remove("waitMs");
    request["wait"] = json!(false);
    let again = w.handle(request)?;
    assert_eq!(again["status"], "pending");
    w.handle(json!({"op":"write","id":"@1","revision":1,"content":"Changed input"}))?;
    assert_eq!(w.handle(again["next"].clone())?["status"], "superseded");
    assert!(!w.busy());
    Ok(())
}

#[test]
fn editing_one_input_leaves_unrelated_saved_and_scratch_jobs_intact() -> Result<()> {
    let tmp = tempdir()?;
    let w = Workspace::open(tmp.path(), true)?;
    w.handle(json!({"op":"open","objective":"Independent computations"}))?;
    w.handle(json!({"op":"write","content":"Replace me"}))?;
    w.handle(json!({"op":"write","content":"Keep me"}))?;
    let submit = |input: &str, python: &str| -> Result<Vec<Value>> {
        let mut pending = vec![];
        for scratch in [false, true] {
            let reply = w.handle(json!({
                "op":"run","scratch":scratch,"inputs":[input],"python":python,
                "wait":false,"detail":true
            }))?;
            assert_eq!(reply["status"], "pending", "{reply}");
            let mut next = reply["next"].clone();
            next["waitMs"] = json!(10000);
            pending.push(next);
        }
        Ok(pending)
    };
    // Both program workers are occupied until the edit. Tasks waiting behind
    // them must survive even though their subjects are outside the edited graph.
    let affected = submit("@1", "import time; time.sleep(30)")?;
    let unrelated = submit(
        "@2",
        "import json, sys\nprint(json.load(sys.stdin)[0]['content'])",
    )?;
    w.handle(json!({"op":"write","id":"@1","revision":1,"content":"Updated"}))?;
    for next in affected {
        assert_eq!(w.handle(next)?["status"], "superseded");
    }
    for next in unrelated {
        let job = w.handle(next)?;
        assert_eq!(job["status"], "finished", "{job}");
        assert_eq!(job["result"]["output"].as_str().unwrap().trim(), "Keep me");
        if job["scratch"] == true {
            assert_eq!(job["request"]["inputs"][0]["id"], "@2");
        }
    }
    Ok(())
}

#[test]
fn scratch_requires_inline_code_and_cannot_pin_or_certify() -> Result<()> {
    let tmp = tempdir()?;
    let w = Workspace::open(tmp.path(), true)?;
    let root =
        w.handle(json!({"op":"open","objective":"Scratch policies","formal":"True"}))?["root"]
            .clone();
    w.handle(json!({"op":"write","language":"python","content":"print(0)"}))?;
    for request in [
        json!({"op":"run","scratch":true,"id":"@1","revision":1}),
        json!({"op":"check","scratch":true,"id":root,"revision":1}),
        json!({"op":"check","scratch":true,"formal":"True","pin":true}),
        json!({"op":"check","scratch":true,"proves":root,"content":"trivial","certify":true}),
    ] {
        assert!(w.handle(request.clone()).is_err(), "{request}");
    }
    Ok(())
}

#[test]
#[ignore = "requires the pinned Lean toolchain"]
fn scratch_proof_iterations_do_not_publish_a_verdict() -> Result<()> {
    let tmp = tempdir()?;
    let w = Workspace::open(tmp.path(), false)?;
    let root = w
        .handle(json!({"op":"open","objective":"Reflexivity","formal":"∀ n : Nat, n = n"}))?["root"]
        .clone();
    let first = w.handle(json!({
        "op":"check","proves":root,"lean":"intro n","scratch":true,"waitMs":120000
    }))?;
    assert_eq!(first["status"], "open", "{first}");
    let mut request = json!({
        "op":"check", "proves":root, "lean":"intro n\nrfl", "scratch":true,
        "compareTo":first["job"]["id"], "waitMs":120000
    });
    let next = w.handle(request.clone())?;
    assert_eq!(next["status"], "checked", "{next}");
    let delta = &next["check"]["delta"];
    assert_eq!(delta["previousJob"], first["job"]["id"]);
    assert!(delta["removedGoals"].as_u64().unwrap() > 0);
    assert_eq!(delta["remainingGoals"], 0);
    assert_eq!(next["check"]["verification"]["freshReplay"], false);
    let objective = w.handle(json!({"op":"read","id":root}))?;
    assert_eq!(objective["status"], "open");
    assert_ne!(objective["pinned"], true);

    request.as_object_mut().unwrap().remove("scratch");
    request["certify"] = json!(true);
    let saved = w.handle(request)?;
    assert_eq!(saved["id"], "@1");
    assert_eq!(saved["check"]["delta"]["remainingGoals"], 0, "{saved}");
    assert_eq!(saved["check"]["verification"]["freshReplay"], true);
    assert_eq!(saved["check"]["verification"]["root"], true);
    Ok(())
}
