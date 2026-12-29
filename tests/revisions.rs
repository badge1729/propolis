//! Revision and rollback guarantees at the public JSON boundary.
use anyhow::Result;
use propolis::Workspace;
use serde_json::json;
use tempfile::tempdir;

#[test]
fn unrelated_large_records_do_not_participate_in_new_writes() -> Result<()> {
    let project = tempdir()?;
    let w = Workspace::open(project.path(), false)?;
    let root = w.handle(json!({"op":"write","objective":"Parity"}))?;
    let first = w.handle(json!({"op":"write","content":"x".repeat(16000)}))?;
    let objects = project.path().join(".propolis/objects");
    let attachment = std::fs::read_dir(objects)?.next().unwrap()?.path();
    std::fs::write(attachment, "broken test fixture")?;
    let short = w.handle(json!({"op":"write","role":"approach","content":"Consider odd integers.","related":[root["root"]]}))?;
    assert_eq!(short["id"], "@2");
    assert!(
        w.handle(json!({"op":"write","content":"Missing premise","inputs":[first["id"]]}))
            .is_err()
    );
    let next = w.handle(json!({"op":"write","role":"handoff","content":"Check both cases.","related":[short["id"]]}))?;
    assert_eq!(next["id"], "@3");
    assert_eq!(
        w.handle(json!({"op":"read","id":"@3"}))?["content"],
        "Check both cases."
    );
    Ok(())
}

#[test]
fn failed_planning_leaves_no_root_record_event_or_job() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    // Prose passes field validation but cannot be checked in Lean.
    let error = w
        .handle(json!({"op":"write","content":"draft","check":true}))
        .unwrap_err();
    assert!(error.to_string().contains("Check a statement"), "{error}");
    assert_eq!(w.handle(json!({}))?["investigations"], json!([]));
    let row = w.handle(json!({"op":"write","content":"draft"}))?;
    assert_eq!(row["id"], "@1");
    let events = w.handle(json!({"op":"events"}))?;
    assert!(
        w.handle(json!({
            "op":"edit", "id":"@1", "revision":1,"append":"attempt", "check":true
        }))
        .is_err()
    );
    assert_eq!(w.handle(json!({"op":"events"}))?, events);
    assert_eq!(w.handle(json!({"op":"jobs"}))?["jobs"], json!([]));
    assert_eq!(
        w.handle(json!({"op":"read","id":"@1"}))?["content"],
        "draft"
    );
    Ok(())
}

#[test]
fn removing_a_link_checks_the_supplied_pin() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    w.handle(json!({"op":"write","content":"First"}))?;
    let note = w.handle(json!({"op":"write","content":"Next","related":["@1"]}))?;
    for version in [json!(2), json!(-1), json!("1"), json!(null)] {
        assert!(
            w.handle(json!({
                "op":"edit","id":"@2","revision":1,
                "removeLinks":[{"id":"@1","rel":"related","version":version}]
            }))
            .is_err()
        );
    }
    let changed = w.handle(json!({
        "op":"edit","id":"@2","revision":1,"removeLinks":note["links"],"detail":true
    }))?;
    assert_eq!(changed["links"], json!([]));
    assert_eq!(changed["version"], 1);
    assert_eq!(changed["revision"], 2);
    Ok(())
}

#[test]
fn history_offsets_do_not_overflow_or_change_the_head() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    w.handle(json!({"op":"write","content":"\n\nFirst line"}))?;
    w.handle(json!({"op":"edit","id":"@1","revision":1,"title":"Second"}))?;
    let past = w.handle(json!({"op":"history","id":"@1","offset":i64::MAX}))?;
    assert_eq!(past["total"], 2);
    assert_eq!(past["history"], json!([]));
    let history = w.handle(json!({"op":"history","id":"@1","offset":1}))?;
    assert_eq!(history["history"][0]["title"], "First line");
    Ok(())
}

#[test]
fn program_pages_survive_a_material_edit_and_restart() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), false)?;
    let run = w.handle(json!({
        "op":"run","python":"import sys; sys.stdout.write('abcdefg' * 1900)"
    }))?;
    let page = w.handle(json!({"op":"read","id":run["id"],"field":"output","limit":7}))?;
    assert_eq!(page["text"], "abcdefg");
    assert_eq!(page["pageRequest"]["job"], run["job"]["id"]);
    let mut mismatched = page["pageRequest"].clone();
    mismatched["id"] = run["root"].clone();
    assert!(w.handle(mismatched).is_err());
    w.handle(json!({"op":"edit","id":run["id"],"revision":1,"content":"print('new')"}))?;
    drop(w);
    let reopened = Workspace::open(dir.path(), false)?;
    let continuation = reopened.handle(page["pageRequest"].clone())?;
    assert_eq!(continuation["status"], "historical");
    assert_eq!(continuation["offset"], 7);
    assert_eq!(continuation["text"], "abcdefg");
    let head = reopened.handle(json!({"op":"read","id":run["id"]}))?;
    assert!(head.get("result").is_none());
    Ok(())
}

#[test]
fn frozen_definitions_survive_restoring_their_original_prose() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let note = w.handle(json!({"op":"write","content":"Define one"}))?;
    let root = &note["root"];
    w.handle(json!({"op":"edit","id":"@1","revision":1,"lean":"def one := 1"}))?;
    w.handle(json!({"op":"edit","id":root,"revision":1,"formal":"one = 1","uses":["@1"]}))?;
    w.handle(json!({"op":"restore","id":"@1","revision":2,"fromRevision":1}))?;
    let goal = w.handle(json!({"op":"edit","id":root,"revision":2,"title":"One"}))?;
    assert_eq!(goal["links"][0]["pinned"], true);
    assert_eq!(goal["links"][0]["revision"], 2);
    assert_eq!(goal["stale"], false);
    Ok(())
}

#[test]
fn explicitly_changing_the_revision_fed_to_a_program_invalidates_the_result() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    w.handle(json!({"op":"write","content":"a"}))?;
    let program = w.handle(json!({
        "op":"run","inputs":["@1"],
        "python":"import sys,json; print(json.load(sys.stdin)[0]['revision'])"
    }))?;
    assert_eq!(program["result"]["output"].as_str().unwrap().trim(), "1");
    w.handle(json!({"op":"edit","id":"@1","revision":1,"title":"new title"}))?;
    // Editorial changes leave old pins usable. Only replacing the pin changes stdin.
    let unchanged = w.handle(json!({"op":"read","id":"@2"}))?;
    assert_eq!(unchanged["result"], program["result"]);
    let changed = w.handle(json!({
        "op":"edit","id":"@2","revision":1,"links":[{"id":"@1","rel":"input"}]
    }))?;
    assert_eq!(changed["version"], 2);
    assert!(changed.get("result").is_none());
    let rerun = w.handle(json!({"op":"run","id":"@2","revision":2}))?;
    assert_eq!(rerun["result"]["output"].as_str().unwrap().trim(), "2");
    Ok(())
}
