//! A finite witness is a reproducible test case, never a Lean result.
use anyhow::Result;
use propolis::Workspace;
use serde_json::{Value, json};
use tempfile::tempdir;

#[test]
fn replay_retests_the_same_case_against_a_reviewed_statement_and_preserves_history() -> Result<()> {
    let dir = tempdir()?;
    let ws = Workspace::open(dir.path(), true)?;
    ws.handle(json!({"op":"open","objective":"Upper bounds"}))?;
    let statement = ws.handle(json!({"op":"write","formal":"∀ n : Nat, n < 2"}))?;
    let extra = ws.handle(json!({"op":"write","content":"Natural numbers"}))?;
    let case = json!({"n":2});
    let test = r#"import json, sys
claim, domain = json.load(sys.stdin)
assert 'witness' not in domain and 'testScope' not in domain
assert domain['content'] == 'Natural numbers'
assert claim['testScope'] == 'n = 2'
bound = int(claim['formal'].split()[-1])
print(json.dumps([claim['revision'], claim['witness']['n'] < bound]))"#;
    let first = ws.handle(json!({
        "op":"run","inputs":[statement["id"],extra["id"]],"scope":"n = 2",
        "witness":case,"tag":"counterexample","related":[extra["root"]],"python":test,"detail":true
    }))?;
    assert_eq!(first["status"], "finished", "{first}");
    assert_eq!(first["result"]["evidence"], "experimental");
    let context = ws.handle(json!({"op":"context","id":statement["id"]}))?;
    assert_eq!(context["negativeFindings"][0]["id"], first["id"]);
    assert_eq!(
        first["result"]["output"].as_str().unwrap().trim(),
        "[1, false]"
    );
    let read = |id: &Value| ws.handle(json!({"op":"read","id":id,"detail":true}));
    assert_eq!(read(&statement["id"])?["status"], "open");

    ws.handle(json!({"op":"write","id":statement["id"],"revision":1,"formal":"∀ n : Nat, n < 3"}))?;
    let replay = |revision: i64, against: i64| {
        ws.handle(json!({
            "op":"run","id":first["id"],"revision":revision,"against":against,"detail":true
        }))
    };
    assert!(replay(1, 1).is_err(), "the target revision must match");
    assert!(replay(2, 2).is_err(), "the program revision must match");
    let context = ws.handle(json!({"op":"context","id":statement["id"]}))?;
    let suggested = &context["needsAttention"][0]["retestRequest"];
    assert_eq!(suggested["id"], first["id"], "{context}");
    assert_eq!(suggested["against"], 2);
    let second = replay(1, 2)?;
    assert_eq!(second["status"], "finished", "{second}");
    assert_ne!(second["id"], first["id"]);
    assert_eq!(second["tag"], "retest");
    assert_eq!(second["witness"], case);
    assert_eq!(second["scope"], first["scope"]);
    assert_eq!(second["content"], test);
    assert_eq!(second["links"][0]["id"], statement["id"]);
    assert_eq!(second["links"][0]["revision"], 2);
    assert_eq!(second["links"][1], first["links"][1]);
    assert_eq!(second["result"]["evidence"], "experimental");
    assert_eq!(
        second["result"]["output"].as_str().unwrap().trim(),
        "[2, true]"
    );
    assert_eq!(read(&statement["id"])?["status"], "open");

    let original = read(&first["id"])?;
    assert_eq!(original["revision"], 1);
    assert_eq!(original["status"], "stale");
    assert_eq!(original["links"][0]["revision"], 1);
    let receipt = ws.handle(json!({"op":"job","job":first["job"]["id"],"detail":true}))?;
    assert_eq!(receipt["result"]["output"], first["result"]["output"]);

    ws.handle(json!({"op":"write","id":extra["id"],"revision":1,"content":"Integers"}))?;
    assert!(
        replay(1, 2).is_err(),
        "other inputs cannot be silently updated"
    );
    Ok(())
}

#[test]
fn witnesses_require_scope_a_statement_first_and_bounded_nonnull_json() -> Result<()> {
    let dir = tempdir()?;
    let ws = Workspace::open(dir.path(), true)?;
    let root = ws.handle(json!({"op":"open","objective":"Small cases","formal":"True"}))?;
    let note = ws.handle(json!({"op":"write","content":"Not a statement"}))?;
    let request = json!({
        "op":"run","witness":false,"python":"import json,sys; print(json.dumps(json.load(sys.stdin)[0]['witness']))",
        "inputs":[root["root"]],"scope":"booleans"
    });
    let nested = (0..123).fold(json!(0), |v, _| Value::Array(vec![v]));
    for (key, bad) in [
        ("inputs", json!([])),
        ("inputs", json!([note["id"], root["root"]])),
        ("scope", json!(" ")),
        ("witness", Value::Null),
        ("witness", nested),
        ("witness", json!("α".repeat(2048))),
    ] {
        let mut invalid = request.clone();
        invalid[key] = bad;
        assert!(ws.handle(invalid).is_err(), "accepted invalid {key}");
    }
    for case in [json!(false), json!([]), json!("")] {
        let mut q = request.clone();
        q["witness"] = case.clone();
        let run = ws.handle(q)?;
        assert_eq!(run["status"], "finished", "{run}");
        assert_eq!(run["witness"], case);
        let output: Value = serde_json::from_str(run["result"]["output"].as_str().unwrap())?;
        assert_eq!(output, case);
        let saved = ws.handle(json!({"op":"read","id":run["id"]}))?;
        assert_eq!(saved["witness"], case);
    }
    Ok(())
}

#[test]
fn witness_digits_survive_execution_and_archive_restore() -> Result<()> {
    let dir = tempdir()?;
    let source = dir.path().join("source");
    let archive = dir.path().join("case.prop");
    let restored = dir.path().join("restored");
    std::fs::create_dir(&source)?;
    let ws = Workspace::open(&source, false)?;
    let root = ws.handle(json!({"op":"open","objective":"Large integers"}))?;
    let digits =
        "[1329227995784915872903807060280344577,-999999999999999999999999,0.10000000000000000001]";
    let run = ws.handle(json!({
        "op":"run","inputs":[root["root"]],"scope":"One exact input",
        "witness":serde_json::from_str::<Value>(digits)?,
        "python":"import decimal, json, sys\nw = json.load(sys.stdin, parse_float=decimal.Decimal)[0]['witness']\nprint('[' + ','.join(map(str, w)) + ']')"
    }))?;
    assert_eq!(run["result"]["output"].as_str().unwrap().trim(), digits);
    assert_eq!(run["witness"].to_string(), digits);
    drop(ws);
    propolis::portable::pack(&source, &archive)?;
    propolis::portable::restore(&archive, &restored)?;
    let ws = Workspace::open(&restored, false)?;
    let saved = ws.handle(json!({"op":"read","id":run["id"]}))?;
    assert_eq!(saved["witness"].to_string(), digits);
    let context = ws.handle(json!({"op":"context"}))?;
    assert!(context["negativeFindings"].is_null());
    assert_eq!(context["experiments"][0]["id"], run["id"]);
    let job = ws.handle(json!({"op":"job","job":run["job"]["id"],"detail":true}))?;
    assert_eq!(job["request"]["inputs"][0]["witness"].to_string(), digits);
    Ok(())
}
