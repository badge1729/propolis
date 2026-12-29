use anyhow::Result;
use propolis::Workspace;
use serde_json::json;

#[test]
fn agents_share_areas_without_moving_or_invalidating_existing_work() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let root = w.handle(json!({"op":"write","objective":"Odd sums","agent":"lead"}))?;
    assert!(w.handle(json!({}))?["organization"].is_string());
    let plan = w.handle(json!({"op":"write","area":"Pairing","agent":"alice",
        "role":"approach","content":"## Pair the ends\nWatch the middle term."}))?;
    assert_eq!(plan["title"], "Pair the ends");
    let lemma = w.handle(json!({"op":"write","agent":"bob","title":"Odd middle term",
        "related":["@1"],"formal":"1 = 1"}))?;
    assert_eq!(lemma["area"], "Pairing");
    let proof = w.handle(json!({"op":"write","agent":"carol","proves":"@2","content":"rfl"}))?;
    assert_eq!(proof["area"], "Pairing");
    assert_eq!(proof["title"], "Proof attempt · Odd middle term");
    assert_eq!(proof["agent"], "carol");
    let handoff = w.handle(json!({"op":"write","agent":"alice","role":"handoff",
        "related":["@1","@3"],"title":"Middle term remains","content":"Check @3."}))?;
    assert_eq!(handoff["area"], "Pairing");
    let resume = w.handle(json!({}))?;
    assert!(resume["organization"].is_null());
    assert!(resume["changes"].is_null());
    assert!(resume["focus"].is_null());
    assert_eq!(
        resume["areas"][0]["agents"],
        json!(["alice", "bob", "carol"])
    );
    assert_eq!(resume["areas"][0]["handoff"], handoff["id"]);
    let focused = w.handle(resume["areas"][0]["contextRequest"].clone())?;
    assert_eq!(focused["handoffs"][0]["id"], handoff["id"]);
    let next = &focused["handoffs"][0]["links"][0]["readRequest"];
    let first = w.handle(next.clone())?;
    assert_eq!(first["id"], "@1");
    assert_eq!(first["revision"], plan["revision"]);
    let moved = w.handle(json!({"op":"edit","id":"@1","revision":1,"area":"Bounds"}))?;
    assert_eq!(moved["version"], 1);
    assert_eq!(w.handle(json!({"op":"read","id":"@2"}))?["area"], "Pairing");
    let across = w.handle(json!({"op":"write","content":"Both","related":["@1","@2"]}))?;
    assert_ne!(across["area"], "Pairing");
    assert_ne!(across["area"], "Bounds");
    for area in ["", "Third"] {
        let explicit = w.handle(
            json!({"op":"write","content":"Other","related":["@1"],"area":area,"detail":true}),
        )?;
        assert_eq!(explicit["area"], area);
    }
    let snapshot = w.handle(json!({"op":"snapshot","root":root["root"]}))?;
    let row = snapshot["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "@3")
        .unwrap();
    assert_eq!(row["area"], "Pairing");
    assert_eq!(row["agent"], "carol");
    assert_eq!(row["conclusion"]["id"], "@2");
    Ok(())
}

#[test]
fn a_team_can_resume_all_six_areas_from_the_default_overview() -> Result<()> {
    let project = tempfile::tempdir()?;
    let w = Workspace::open(project.path(), true)?;
    w.handle(json!({"op":"write","objective":"Odd squares"}))?;
    for n in 0..24 {
        w.handle(json!({
            "op":"write","agent":format!("author-{}", n%8),"area":format!("Area {}", n%6),
            "role":if n < 6 { "approach" } else { "observation" },
            "title":format!("Case {n}"), "content":"A".repeat(2048)
        }))?;
    }
    for n in 0..6 {
        w.handle(
            json!({"op":"write","agent":format!("author-{n}"),"role":"handoff",
            "title":"Prove the parity step","content":"Check the even factor.",
            "related":[format!("@{}", n+1)]}),
        )?;
    }
    let summary = w.handle(json!({}))?;
    assert!(summary.to_string().chars().count() <= 4096);
    assert_eq!(summary["areaCount"], 6);
    let areas = summary["areas"].as_array().unwrap();
    assert_eq!(areas.len(), 6);
    for area in areas {
        let focused = w.handle(area["contextRequest"].clone())?;
        assert_eq!(focused["handoffs"][0]["id"], area["handoff"]);
        assert_eq!(focused["handoffs"][0]["area"], area["area"]);
    }
    Ok(())
}

#[test]
fn a_shared_cursor_keeps_each_area_quiet_without_losing_events() -> Result<()> {
    let project = tempfile::tempdir()?;
    let w = Workspace::open(project.path(), true)?;
    w.handle(json!({"op":"write","objective":"Odd squares"}))?;
    w.handle(json!({"op":"write","agent":"one","area":"Parity","content":"First"}))?;
    let initial = w.handle(json!({"area":"Parity"}))?;
    for revision in 1..=2 {
        w.handle(json!({"op":"edit","id":"@1","revision":revision,"append":"\nMore."}))?;
    }
    w.handle(json!({"op":"write","agent":"two","area":"Bounds","content":"Unrelated"}))?;

    let preview = w.handle(initial["nextRequest"].clone())?;
    assert_eq!(preview["changes"].as_array().unwrap().len(), 1);
    assert_eq!(preview["changes"][0]["id"], "@1");
    assert_eq!(preview["changes"][0]["revision"], 3);
    assert!(!preview.to_string().contains("Unrelated"));
    let log = w.handle(preview["eventsRequest"].clone())?;
    assert_eq!(log["events"].as_array().unwrap().len(), 3);
    assert_eq!(log["cursor"], preview["cursor"]);
    let idle = w.handle(preview["nextRequest"].clone())?;
    assert!(idle["changes"].is_null());
    assert_eq!(idle["nextRequest"]["area"], "Parity");
    Ok(())
}

#[test]
fn generated_titles_identify_code_without_claiming_success() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let program = w.handle(
        json!({"op":"write","language":"python","content":"for i in range(5):\n    print(i)"}),
    )?;
    assert_eq!(program["title"], "Python experiment @1");
    let defs = w.handle(json!({"op":"write","lean":"import Init\ndef witness := 1"}))?;
    assert_eq!(defs["title"], "Lean declarations · witness");
    let goal = w.handle(json!({"op":"write","formal":"1 = 2"}))?;
    let proof = w.handle(json!({"op":"write","refutes":goal["id"],"content":"by decide"}))?;
    assert_eq!(proof["title"], "Refutation attempt · 1 = 2");
    let title = w.handle(
        json!({"op":"write","title":"Parity","language":"rust","content":"fn main() {}"}),
    )?;
    assert_eq!(title["title"], "Parity");
    Ok(())
}
