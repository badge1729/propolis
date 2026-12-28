use super::*;
use serde_json::{Value, json};
use tempfile::TempDir;
const ROOT: &str = "aaaaaaaa-bbbb-cccc-dddd-aaaaaaaaaaaa";
const OTHER: &str = "bbbbbbbb-bbbb-cccc-dddd-aaaaaaaaaaaa";

fn fixture() -> Result<TempDir> {
    let project = tempfile::tempdir()?;
    let home = project.path().join(".propolis-workspace");
    fs::create_dir_all(home.join("areas").join(ROOT))?;
    write_book(&home, ROOT, ROOT, json!({}))?;
    Ok(project)
}

fn write_book(home: &Path, id: &str, lab: &str, extra: Value) -> Result<()> {
    let mut data = json!({"id":id,"lab":lab,"revision":1,"format":1,"agent":"Ada",
        "goal":"Odd squares","notes":[],"updated":"2026-01-01T00:00:00Z"});
    data.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    Ok(fs::write(
        home.join(format!("{id}.json")),
        data.to_string(),
    )?)
}

fn append(
    home: &Path,
    sequence: usize,
    id: &str,
    revision: i64,
    kind: &str,
    extra: Value,
) -> Result<()> {
    let mut data = json!({"id":id,"sequence":sequence,"revision":revision,"kind":kind,"agent":"Ada",
         "content":"sample","from":[],"updated":"2026-01-01T00:00:00Z"});
    data.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    Ok(fs::write(
        home.join("areas")
            .join(ROOT)
            .join(format!("{sequence}.json")),
        data.to_string(),
    )?)
}

#[test]
fn imports_provenance_without_promoting_computations_or_old_checks() -> Result<()> {
    let project = fixture()?;
    let home = project.path().join(".propolis-workspace");
    let provider = json!({"id":"@1","revision":2});
    let lemma = json!({"id":"@2","revision":1});
    append(&home, 1, "@1", 1, "python", json!({"executing":true}))?;
    append(
        &home,
        2,
        "@1",
        2,
        "python",
        json!({"result":{"status":"finished","output":"42"}}),
    )?;
    append(&home, 3, "@2", 1, "lean", json!({"from":[provider]}))?;
    append(
        &home,
        4,
        "@3",
        1,
        "text",
        json!({"area":"Handoffs","from":[lemma]}),
    )?;
    append(&home, 5, "@4", 1, "javascript", json!({"from":[provider]}))?;
    append(
        &home,
        6,
        "@2",
        2,
        "lean",
        json!({"from":[provider],"title":"renamed"}),
    )?;
    append(
        &home,
        7,
        "@5",
        1,
        "lean",
        json!({"from":[{"id":"@2","revision":2}]}),
    )?;
    append(&home, 8, "@2", 3, "lean", json!({"content":"changed"}))?;
    let check = home.join("history").join(ROOT);
    fs::create_dir_all(&check)?;
    fs::write(check.join("@2.3.json"), r#"{"status":"checked"}"#)?;
    let before = fs::read(home.join(format!("{ROOT}.json")))?;
    let rows = load(project.path(), None)?;
    assert_eq!(rows.len(), 9);
    assert_eq!(rows[0].id, ROOT);
    assert_eq!(
        rows[1].legacy_result.as_ref().unwrap()["status"],
        "interrupted"
    );
    assert_eq!(rows[2].legacy_result.as_ref().unwrap()["output"], "42");
    assert_eq!(rows[3].links[0].rel, "inspired_by");
    assert_eq!(rows[4].kind, "handoff");
    assert_eq!(rows[5].links[0].rel, "input");
    assert_eq!(rows[6].version, rows[3].version);
    assert_eq!(rows[7].links[0].revision, 2);
    assert_eq!(rows[7].links[0].version, 1);
    assert_eq!(rows[7].links[0].rel, "uses");
    assert_ne!(rows[7].links[0].version, rows[8].version);
    assert!(rows[8].legacy_result.is_none());
    assert_eq!(before, fs::read(home.join(format!("{ROOT}.json")))?);
    assert!(!project.path().join(".propolis").exists());
    Ok(())
}

#[test]
fn reconstructs_unicode_step_offsets_and_retains_original_pins() -> Result<()> {
    let project = fixture()?;
    let home = project.path().join(".propolis-workspace");
    append(
        &home,
        1,
        "@1",
        1,
        "lean",
        json!({"content":"def P := True"}),
    )?;
    append(
        &home,
        2,
        "@1",
        2,
        "lean",
        json!({"content":"def P := False"}),
    )?;
    let pin = json!({"id":"@1","revision":1});
    write_book(
        &home,
        OTHER,
        ROOT,
        json!({"revision":2,"research":"P","imports":["Std"],
        "definitions":[pin],"draft":"-- 𝔸\ntrivial","proofs":[pin],
        "history":[{"draft":"","proofs":[]},{"length":5}]}),
    )?;
    let rows = load(project.path(), Some(ROOT))?;
    assert_eq!(rows.len(), 7);
    assert_eq!(rows[3].id, OTHER);
    assert_eq!(rows[3].kind, "statement");
    assert_eq!(rows[3].modules, ["Std"]);
    assert_eq!(rows[3].links[0].version, 1);
    assert_eq!(rows[4].kind, "proof");
    assert_eq!(rows[4].links.len(), 1);
    assert_eq!(rows[5].content, "-- 𝔸");
    assert_eq!(rows[5].links[1].revision, 1);
    assert_eq!(rows[6].content, "-- 𝔸\ntrivial");
    assert_eq!(rows[6].id, rows[4].id);
    assert_eq!(rows[6].revision, 3);
    assert_eq!(rows[6].links[0].rel, "proves");
    assert_eq!(rows[6].links[0].id, OTHER);
    assert_eq!(
        rows[6].name,
        format!("PropolisGoal_{}", OTHER.replace('-', ""))
    );
    Ok(())
}

#[test]
fn explicit_import_is_atomic_and_keeps_different_dependencies_distinct() -> Result<()> {
    let project = fixture()?;
    let home = project.path().join(".propolis-workspace");
    write_book(&home, OTHER, OTHER, json!({}))?;
    append(
        &home,
        1,
        "@1",
        1,
        "python",
        json!({
            "content":"print(42)", "result":{"status":"finished","output":"42"}
        }),
    )?;
    let input = json!({"id":"@1","revision":1});
    append(
        &home,
        2,
        "@2",
        1,
        "lean",
        json!({
            "content":"theorem t : True := trivial","from":[input]
        }),
    )?;
    append(&home, 3, "@3", 1, "python", json!({"from":[input]}))?;
    let w = crate::Workspace::open(project.path(), true)?;
    let list = || w.handle(json!({"op":"list"}));
    let preview = w.handle(json!({"op":"import","preview":true}))?;
    assert_eq!(preview["revisions"], 5);
    assert_eq!(list()?["investigations"], json!([]));
    w.handle(json!({"op":"import","root":OTHER}))?;
    // ROOT sorts before OTHER. A conflict on the second root must undo
    // all the earlier writes in the same import.
    assert!(w.handle(json!({"op":"import"})).is_err());
    assert_eq!(list()?["investigations"].as_array().unwrap().len(), 1);
    w.handle(json!({"op":"import","root":ROOT}))?;
    let read = |id: &str| w.handle(json!({"op":"read","root":ROOT,"id":id}));
    assert_eq!(read("@1")?["result"]["output"], "42");
    assert_eq!(
        w.handle(json!({"op":"jobs","root":ROOT}))?["jobs"],
        json!([])
    );
    w.handle(json!({"op":"edit","root":ROOT,"id":"@1","revision":1,"title":"Renamed experiment"}))?;
    assert_eq!(read("@1")?["version"], 1);
    assert_eq!(read("@1")?["result"]["output"], "42");
    assert_eq!(read("@3")?["stale"], false);
    w.handle(json!({"op":"edit","root":ROOT,"id":"@1","revision":2,"content":"print(43)"}))?;
    assert!(read("@1")?["result"].is_null());
    assert_eq!(read("@2")?["status"], "unchecked");
    assert_eq!(read("@3")?["status"], "stale");
    w.shutdown();
    Ok(())
}

#[test]
fn validates_historical_inputs_and_fails_closed_on_broken_logs() -> Result<()> {
    let project = fixture()?;
    let home = project.path().join(".propolis-workspace");
    write_book(&home, OTHER, OTHER, json!({}))?;
    append(&home, 1, "@1", 1, "lean", json!({}))?;
    append(
        &home,
        3,
        "@1",
        2,
        "lean",
        json!({"from":[{"id":"@2","revision":1}]}),
    )?;
    assert_eq!(load(project.path(), Some(OTHER))?.len(), 1);
    let err = load(project.path(), None).err().unwrap();
    assert!(format!("{err:#}").contains("missing record 2"));
    append(
        &home,
        2,
        "@2",
        1,
        "lean",
        json!({"from":[{"id":"@1","revision":1}]}),
    )?;
    let err = load(project.path(), None).err().unwrap();
    assert!(format!("{err:#}").contains("cyclic input"));
    append(&home, 3, "@1", 2, "lean", json!({"content":"changed"}))?;
    append(
        &home,
        4,
        "@3",
        1,
        "lean",
        json!({"from":[{"id":"@2","revision":1}]}),
    )?;
    let err = load(project.path(), None).err().unwrap();
    assert!(format!("{err:#}").contains("stale or cyclic input @2"));
    assert!(load(project.path(), Some("../other")).is_err());
    Ok(())
}

#[test]
fn a_note_moved_to_handoffs_keeps_both_historical_roles() -> Result<()> {
    let project = fixture()?;
    let home = project.path().join(".propolis-workspace");
    append(&home, 1, "@1", 1, "text", json!({"area":"Notes"}))?;
    append(&home, 2, "@1", 2, "text", json!({"area":"Handoffs"}))?;
    let rows = load(project.path(), None)?;
    assert_eq!(rows[1].kind, "note");
    assert_eq!(rows[2].kind, "handoff");
    assert_eq!(rows[1].version, rows[2].version);
    Ok(())
}

#[test]
fn undo_rejects_split_surrogates_and_impossible_states() -> Result<()> {
    let project = fixture()?;
    let home = project.path().join(".propolis-workspace");
    for undo in [
        json!({"length":1}),
        json!({"length":3}),
        json!({"draft":"", "length":0}),
    ] {
        write_book(
            &home,
            ROOT,
            ROOT,
            json!({
                "revision":2, "research":"True", "draft":"𝔸", "history":[undo]
            }),
        )?;
        let err = load(project.path(), None).unwrap_err();
        assert!(format!("{err:#}").contains("undo"));
    }
    Ok(())
}
