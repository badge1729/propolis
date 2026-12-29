//! Revision and rollback guarantees at the public JSON boundary.
use anyhow::Result;
use propolis::Workspace;
use serde_json::json;
use tempfile::tempdir;

#[test]
fn legacy_navigation_links_round_trip_without_losing_distinct_revisions() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), false)?;
    w.handle(json!({"op":"open","objective":"Sources"}))?;
    w.handle(json!({"op":"write","content":"Article"}))?;
    w.handle(json!({"op":"write","id":"@1","revision":1,"content":"Updated article"}))?;
    w.handle(json!({"op":"write","content":"Review","related":["@1"]}))?;
    drop(w);
    let db = rusqlite::Connection::open(dir.path().join(".propolis/workspace.sqlite3"))?;
    let links = json!([
        {"id":"@1","rel":"cites","revision":1,"version":1},
        {"id":"@1","rel":"reviews","revision":1,"version":1},
        {"id":"@1","rel":"related","revision":2,"version":2}
    ]);
    db.execute(
        "UPDATE records SET data=json_set(data,'$.links',json(?1)) WHERE id='@2'",
        [links.to_string()],
    )?;
    drop(db);
    let w = Workspace::open(dir.path(), false)?;
    let read = w.handle(json!({"op":"read","id":"@2","detail":true}))?;
    let expected = json!([
        {"root":read["root"],"id":"@1","rel":"related","revision":1,"version":1},
        {"root":read["root"],"id":"@1","rel":"related","revision":2,"version":2}
    ]);
    assert_eq!(read["links"], expected);
    let edit = w.handle(
        json!({"op":"write","id":"@2","revision":1,"append":"Conclusion",
        "links":read["links"],"detail":true}),
    )?;
    assert_eq!(edit["links"], expected);
    let changed = w.handle(json!({"op":"write","id":"@2","revision":2,
        "removeLinks":[expected[1]],"detail":true}))?;
    assert_eq!(changed["links"], json!([expected[0]]));
    Ok(())
}

#[test]
fn title_only_evidence_invalidates_consumers_until_each_pin_is_reviewed() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), false)?;
    w.handle(json!({"op":"open","objective":"Bounds"}))?;
    w.handle(json!({"op":"write","title":"n > 5","content":" \t "}))?;
    w.handle(json!({"op":"write","content":"n > 4","inputs":["@1"]}))?;
    w.handle(json!({"op":"write","content":"n > 3","inputs":["@2"]}))?;
    let edit = w.handle(json!({"op":"write","id":"@1","revision":1,"title":"n > 2"}))?;
    assert_eq!(edit["invalidated"], json!(["@2", "@3"]));
    drop(w);
    let w = Workspace::open(dir.path(), false)?;
    assert_eq!(w.handle(json!({"op":"read","id":"@3"}))?["stale"], true);
    assert!(
        w.handle(json!({"op":"write","content":"Old premise","inputs":["@1"]}))
            .is_err()
    );
    for (id, input, content) in [("@2", "@1", "n > 1"), ("@3", "@2", "n > 0")] {
        w.handle(json!({"op":"write","id":id,"revision":1,"content":content,
            "links":[{"rel":"input","id":input,"revision":2}]}))?;
    }
    assert_eq!(w.handle(json!({"op":"read","id":"@3"}))?["stale"], false);
    Ok(())
}

#[test]
fn programs_receive_the_sole_text_of_a_claim() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let root = w.handle(json!({"op":"open","objective":"n > 5"}))?;
    w.handle(json!({"op":"write","title":"x > 2","content":"   "}))?;
    let result = w.handle(json!({"op":"run","inputs":[root["root"],"@1"],
        "javascript":"process.stdin.pipe(process.stdout)"}))?;
    let inputs: serde_json::Value =
        serde_json::from_str(result["result"]["output"].as_str().unwrap())?;
    assert_eq!(inputs[0]["content"], "n > 5");
    assert_eq!(inputs[1]["content"], "x > 2");
    Ok(())
}

#[test]
fn generated_titles_follow_content_and_explicit_titles_survive_edits() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), false)?;
    w.handle(json!({"op":"open","objective":"Bounds"}))?;
    w.handle(json!({"op":"write","content":"Odd squares"}))?;
    w.handle(json!({"op":"write","title":"Lemma","content":"Lemma"}))?;
    drop(w);
    let w = Workspace::open(dir.path(), false)?;
    for (id, expected) in [("@1", "Even squares"), ("@2", "Lemma")] {
        let edit = w.handle(json!({"op":"write","id":id,"revision":1,"content":"Even squares"}))?;
        assert_eq!(edit["title"], expected);
        assert!(edit.get("generated_title").is_none());
    }
    let hits = w.handle(json!({"op":"search","query":"Odd squares","projectFiles":false}))?;
    assert_eq!(hits["total"], 0);
    w.handle(json!({"op":"write","id":"@1","revision":2,"title":"Bound"}))?;
    let edit = w.handle(json!({"op":"write","id":"@1","revision":3,"content":"New body"}))?;
    assert_eq!(edit["title"], "Bound");
    let historical = w.handle(json!({"op":"read","id":"@1","revision":1,"detail":true}))?;
    assert_eq!(historical["title"], "Odd squares");
    assert!(historical.get("generated_title").is_none());
    Ok(())
}

#[test]
fn unrelated_large_records_do_not_participate_in_new_writes() -> Result<()> {
    let project = tempdir()?;
    let w = Workspace::open(project.path(), false)?;
    let root = w.handle(json!({"op":"write","objective":"Parity"}))?;
    let first = w.handle(json!({"op":"write","content":"x".repeat(16000)}))?;
    rusqlite::Connection::open(project.path().join(".propolis/workspace.sqlite3"))?.execute(
        "UPDATE attachments SET bytes=?1",
        [b"broken test fixture".as_slice()],
    )?;
    let short = w.handle(
        json!({"op":"write","content":"Consider odd integers.","related":[root["root"]]}),
    )?;
    assert_eq!(short["id"], "@2");
    assert!(
        w.handle(json!({"op":"write","content":"Missing premise","inputs":[first["id"]]}))
            .is_err()
    );
    let next =
        w.handle(json!({"op":"write","content":"Check both cases.","related":[short["id"]]}))?;
    assert_eq!(next["id"], "@3");
    assert_eq!(
        w.handle(json!({"op":"read","id":"@3"}))?["content"],
        "Check both cases."
    );
    Ok(())
}

#[test]
fn edits_restores_and_reruns_ignore_an_unrelated_missing_blob() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), false)?;
    w.handle(json!({"op":"open","objective":"Local revisions"}))?;
    w.handle(json!({"op":"write","content":"x".repeat(16000)}))?;
    rusqlite::Connection::open(dir.path().join(".propolis/workspace.sqlite3"))?
        .execute("DELETE FROM attachments", [])?;
    assert!(w.handle(json!({"op":"read","id":"@1"})).is_err());

    w.handle(json!({"op":"write","content":"Original"}))?;
    w.handle(json!({"op":"write","content":"Replacement"}))?;
    w.handle(json!({"op":"write","content":"Derived","inputs":["@2"]}))?;
    w.handle(json!({"op":"write","content":"Downstream","inputs":["@4"]}))?;
    let edited = w.handle(json!({
        "op":"write","id":"@4","revision":1,
        "links":[{"rel":"input","id":"@3"}]
    }))?;
    assert_eq!(edited["invalidated"], json!(["@5"]));
    let restored = w.handle(json!({"op":"restore","id":"@4","revision":2,"fromRevision":1}))?;
    assert_eq!(restored["links"][0]["id"], "@2");
    let changed = w.handle(json!({"op":"write","id":"@2","revision":1,"append":"Correction"}))?;
    // The old consumer was already stale. Only @4 is newly invalidated.
    assert_eq!(changed["invalidated"], json!(["@4"]));

    w.handle(json!({"op":"run","python":"print(42)"}))?;
    w.handle(json!({"op":"write","content":"Output","inputs":["@6"]}))?;
    let rerun = w.handle(json!({"op":"run","id":"@6","revision":1}))?;
    assert_eq!(rerun["invalidated"], json!(["@7"]));
    Ok(())
}

#[test]
fn failed_planning_leaves_no_record_event_or_job() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), false)?;
    w.handle(json!({"op":"open","objective":"Research"}))?;
    let before = w.handle(json!({"op":"events"}))?;
    // Prose passes field validation but cannot be checked in Lean.
    let error = w
        .handle(json!({"op":"write","content":"draft".repeat(4096),"check":true}))
        .unwrap_err();
    assert!(error.to_string().contains("Check a statement"), "{error}");
    assert_eq!(w.handle(json!({"op":"events"}))?, before);
    let db = rusqlite::Connection::open(dir.path().join(".propolis/workspace.sqlite3"))?;
    let objects: i64 = db.query_row("SELECT count(*) FROM attachments", [], |r| r.get(0))?;
    assert_eq!(objects, 0);
    assert!(!dir.path().join(".propolis/objects").exists());
    let row = w.handle(json!({"op":"write","content":"draft"}))?;
    assert_eq!(row["id"], "@1");
    let events = w.handle(json!({"op":"events"}))?;
    assert!(
        w.handle(json!({
            "op":"write", "id":"@1", "revision":1,"append":"attempt", "check":true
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
    w.handle(json!({"op":"open","objective":"Research"}))?;
    w.handle(json!({"op":"write","content":"First"}))?;
    let note = w.handle(json!({"op":"write","content":"Next","related":["@1"]}))?;
    for version in [json!(2), json!(-1), json!("1"), json!(null)] {
        assert!(
            w.handle(json!({
                "op":"write","id":"@2","revision":1,
                "removeLinks":[{"id":"@1","rel":"related","version":version}]
            }))
            .is_err()
        );
    }
    let changed = w.handle(json!({
        "op":"write","id":"@2","revision":1,"removeLinks":note["links"],"detail":true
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
    w.handle(json!({"op":"open","objective":"Research"}))?;
    w.handle(json!({"op":"write","content":"\n\nFirst line"}))?;
    w.handle(json!({"op":"write","id":"@1","revision":1,"title":"Second"}))?;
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
    w.handle(json!({"op":"open","objective":"Research"}))?;
    let run = w.handle(json!({
        "op":"run","python":"import sys; sys.stdout.write('abcdefg' * 1900)"
    }))?;
    let page = w.handle(json!({"op":"read","id":run["id"],"field":"output","limit":7}))?;
    assert_eq!(page["text"], "abcdefg");
    assert_eq!(page["pageRequest"]["job"], run["job"]["id"]);
    assert_eq!(run["detailRequest"]["job"], run["job"]["id"]);
    let mut mismatched = page["pageRequest"].clone();
    mismatched["id"] = run["root"].clone();
    assert!(w.handle(mismatched).is_err());
    w.handle(json!({"op":"write","id":run["id"],"revision":1,"content":"print('new')"}))?;
    drop(w);
    let reopened = Workspace::open(dir.path(), false)?;
    let continuation = reopened.handle(page["pageRequest"].clone())?;
    let detail = reopened.handle(run["detailRequest"].clone())?;
    assert_eq!(detail["job"]["id"], run["job"]["id"]);
    assert_eq!(detail["status"], "historical");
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
    w.handle(json!({"op":"open","objective":"Research"}))?;
    let note = w.handle(json!({"op":"write","content":"Define one"}))?;
    let root = &note["root"];
    w.handle(json!({"op":"write","id":"@1","revision":1,"lean":"def one := 1"}))?;
    w.handle(json!({"op":"write","id":root,"revision":1,"formal":"one = 1","uses":[{"id":"@1","revision":2}]}))?;
    w.handle(json!({"op":"restore","id":"@1","revision":2,"fromRevision":1}))?;
    let goal = w.handle(json!({"op":"write","id":root,"revision":2,"title":"One"}))?;
    assert_eq!(goal["links"][0]["pinned"], true);
    assert_eq!(goal["links"][0]["revision"], 2);
    assert_eq!(goal["stale"], false);
    Ok(())
}

#[test]
fn clearing_an_unsealed_proposition_reactivates_nested_definition_inputs() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let opened = w.handle(json!({"op":"open","objective":"Nested definitions"}))?;
    let root = &opened["root"];
    w.handle(json!({"op":"write","lean":"def one := 1"}))?;
    w.handle(json!({"op":"write","lean":"def two := one + one","uses":["@1"]}))?;
    let formal = w.handle(json!({
        "op":"write","id":root,"revision":1,"formal":"two = 2","uses":["@2"]
    }))?;
    assert_eq!(formal["links"][0]["pinned"], true);
    let cleared = w.handle(json!({"op":"write","id":root,"revision":2,"formal":""}))?;
    assert_ne!(cleared["links"][0]["pinned"], true);
    let changed = w.handle(json!({"op":"write","id":"@1","revision":1,"lean":"def one := 3"}))?;
    assert!(changed["invalidated"].as_array().unwrap().contains(root));
    assert_eq!(w.handle(json!({"op":"read","id":root}))?["stale"], true);
    Ok(())
}

#[test]
fn explicitly_changing_the_revision_fed_to_a_program_invalidates_the_result() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    w.handle(json!({"op":"open","objective":"Research"}))?;
    w.handle(json!({"op":"write","content":"a"}))?;
    let program = w.handle(json!({
        "op":"run","inputs":["@1"],
        "python":"import sys,json; print(json.load(sys.stdin)[0]['revision'])"
    }))?;
    assert_eq!(program["result"]["output"].as_str().unwrap().trim(), "1");
    w.handle(json!({"op":"write","id":"@1","revision":1,"title":"new title"}))?;
    // Editorial changes leave old pins usable. Only replacing the pin changes stdin.
    let unchanged = w.handle(json!({"op":"read","id":"@2"}))?;
    assert_eq!(unchanged["result"], program["result"]);
    let changed = w.handle(json!({
        "op":"write","id":"@2","revision":1,"links":[{"id":"@1","rel":"input"}]
    }))?;
    assert_eq!(changed["version"], 2);
    assert!(changed.get("result").is_none());
    let rerun = w.handle(json!({"op":"run","id":"@2","revision":2}))?;
    assert_eq!(rerun["result"]["output"].as_str().unwrap().trim(), "2");
    Ok(())
}
