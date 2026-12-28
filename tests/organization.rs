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
    assert_eq!(
        resume["areas"][0]["agents"],
        json!(["alice", "bob", "carol"])
    );
    assert_eq!(resume["areas"][0]["handoff"], handoff["id"]);
    let focused = w.handle(resume["areas"][0]["contextRequest"].clone())?;
    assert_eq!(focused["handoffs"][0]["id"], handoff["id"]);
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
