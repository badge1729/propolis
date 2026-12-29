//! Public API models. Expected pins, validity and browse order come from
//! generated actions, independently of the database and its projections.
use anyhow::Result;
use propolis::Workspace;
use serde_json::{Value, json};

#[test]
fn concurrent_branches_are_invalidated_together_and_rebuilt_independently() -> Result<()> {
    use std::{sync::Barrier, thread};
    const WRITERS: usize = 24;
    const WIDTH: usize = 48;

    let project = tempfile::tempdir()?;
    let w = Workspace::open(project.path(), true)?;
    w.handle(json!({"op":"open","objective":"Shared helper"}))?;
    w.handle(json!({"op":"write","formal":"True"}))?;
    w.handle(json!({"op":"write","name":"leaf","proves":"@1","lean":"trivial"}))?;
    let start = Barrier::new(WRITERS);
    thread::scope(|scope| {
        for i in 0..WRITERS {
            let (w, start) = (&w, &start);
            scope.spawn(move || {
                start.wait();
                for j in 0..WIDTH {
                    w.handle(json!({"op":"write","agent":format!("writer-{i}"),
                        "proves":"@1","uses":["@2"],"name":format!("branch_{i}_{j}"),
                        "lean":"exact leaf"}))
                        .unwrap();
                }
            });
        }
    });
    let edited =
        w.handle(json!({"op":"write","id":"@2","revision":1,"lean":"exact True.intro"}))?;
    assert_eq!(edited["invalidatedCount"], WRITERS * WIDTH);
    assert!(edited.get("invalidated").is_none());
    assert!(edited.to_string().chars().count() <= 4096);
    w.handle(json!({"op":"write","id":"@3","revision":1,"lean":"apply leaf"}))?;
    let snapshot = w.handle(json!({"op":"snapshot"}))?;
    let records = snapshot["records"].as_array().unwrap();
    assert_eq!(records.len(), WRITERS * WIDTH + 3);
    assert_eq!(
        records.iter().filter(|r| r["status"] == "stale").count(),
        WRITERS * WIDTH - 1
    );
    assert_eq!(
        find(&snapshot["records"], "id", "@3")["status"],
        "unchecked"
    );
    Ok(())
}

struct Chain {
    root: Value,
    valid_through: usize,
    claims: Vec<String>,
    // Each deduction revision consumes one specific revision of its parent.
    inputs: [Vec<usize>; 2],
}

fn find<'a>(rows: &'a Value, key: &str, id: &str) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|r| r[key] == id)
        .unwrap_or_else(|| panic!("Missing {key}={id} in {rows}"))
}

impl Chain {
    fn check_views(&self, w: &Workspace) -> Result<()> {
        let root = &self.root;
        let snapshot = w.handle(json!({"op":"snapshot","root":root}))?;
        let graph = w.handle(json!({"op":"graph","root":root}))?;
        let search = w.handle(json!({"op":"search","root":root,"projectFiles":false}))?;
        for (index, inputs) in self.inputs.iter().enumerate() {
            let id = format!("@{}", index + 2);
            let parent = format!("@{}", index + 1);
            let revision = *inputs.last().unwrap();
            let stale = index >= self.valid_through;
            let hit = find(&search["hits"], "id", &id);
            let card = find(&snapshot["records"], "id", &id);
            let node = find(&graph["nodes"], "id", &id);
            let read = w.handle(hit["readRequest"].clone())?;
            let context = w.handle(json!({"op":"context","root":root,"id":id}))?;
            for row in [hit, card, node, &context["focus"], &read] {
                assert_eq!(row["id"], id);
                assert_eq!(row["revision"], inputs.len());
                assert_eq!(row["status"] == "stale", stale, "{row}");
                assert_eq!(row["status"], read["status"]);
            }
            assert_eq!(hit["pin"].is_null(), stale);
            let edge = find(&graph["edges"], "from", &id);
            assert_eq!(edge["to"], parent);
            let link = &context["focus"]["links"][0];
            for pin in [edge, link, &card["links"][0], &read["links"][0]] {
                assert_eq!(pin["root"], *root);
                assert_eq!(pin["revision"], revision);
            }
            let cited = w.handle(link["readRequest"].clone())?;
            assert_eq!(cited["id"], parent);
            assert_eq!(cited["revision"], revision);
            if index == 1 {
                // A historical intermediate step must retain its own old premise.
                assert_eq!(cited["links"][0]["revision"], self.inputs[0][revision - 1]);
            }
        }
        Ok(())
    }
}

fn pick(state: &mut u64, n: usize) -> usize {
    *state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
    ((*state >> 32) as usize) % n
}

#[test]
fn generated_edits_preserve_exact_evidence_and_isolate_investigations() -> Result<()> {
    let project = tempfile::tempdir()?;
    let mut w = Workspace::open(project.path(), false)?;
    let mut chains = Vec::new();
    for i in 0..3 {
        let root = w.handle(json!({"op":"open","objective":format!("Chain {i}")}))?["root"].clone();
        let first = format!("n > {i}");
        let mut seed = json!({"op":"write","root":root});
        seed[if i == 0 { "title" } else { "content" }] = json!(first);
        if i == 2 {
            seed["formal"] = json!("   ");
        }
        assert_eq!(w.handle(seed)?["id"], "@1");
        for step in 1..=2 {
            w.handle(json!({"op":"write","root":root,"content":format!("Step {step}"),"inputs":[format!("@{step}")]}))?;
        }
        chains.push(Chain {
            root,
            valid_through: 2,
            claims: vec![first],
            inputs: [vec![1], vec![1]],
        });
    }
    let mut state = 42;
    for turn in 0..84 {
        if turn % 17 == 16 {
            drop(w);
            w = Workspace::open(project.path(), false)?;
        }
        let i = pick(&mut state, chains.len());
        let foreign = chains[(i + 1) % chains.len()].root.clone();
        let chain = &mut chains[i];
        let root = &chain.root;
        let rev = chain.claims.len();
        let field = if i == 0 { "title" } else { "content" };
        let mut edit = json!({"op":"write","root":root,"id":"@1","revision":rev});
        match pick(&mut state, 6) {
            0 | 1 => {
                let claim = format!("n > {}", turn + 10);
                edit[field] = json!(claim);
                w.handle(edit)?;
                chain.claims.push(claim);
                chain.valid_through = 0;
            }
            2 => {
                edit["area"] = json!(format!("Section {turn}"));
                w.handle(edit)?;
                chain.claims.push(chain.claims.last().unwrap().clone());
            }
            3 if rev > 1 => {
                let prior = pick(&mut state, rev - 1);
                let claim = chain.claims[prior].clone();
                if claim != *chain.claims.last().unwrap() {
                    chain.valid_through = 0;
                }
                w.handle(json!({"op":"restore","root":root,"id":"@1","revision":rev,"fromRevision":prior+1}))?;
                chain.claims.push(claim);
            }
            4 if chain.valid_through < 2 => {
                let edge = chain.valid_through + 1;
                let premise = if edge == 1 {
                    rev
                } else {
                    chain.inputs[0].len()
                };
                let step = &mut chain.inputs[edge - 1];
                w.handle(json!({"op":"write","root":root,"id":format!("@{}",edge+1),"revision":step.len(),
                    "links":[{"rel":"input","root":root,"id":format!("@{edge}"),"revision":premise}]}))?;
                step.push(premise);
                chain.valid_through += 1;
            }
            _ => {
                let search = w.handle(json!({"op":"search","root":root,"projectFiles":false}))?;
                let hit = find(&search["hits"], "id", "@1");
                assert_eq!(hit["pin"], json!({"root":root,"id":"@1","revision":rev}));
                assert!(w.handle(json!({"op":"write","root":foreign,"inputs":[hit["pin"]],"content":"Wrong premise"})).is_err());
                assert_eq!(
                    w.handle(hit["readRequest"].clone())?[field],
                    *chain.claims.last().unwrap()
                );
            }
        }
        chain.check_views(&w)?;
        for (index, check) in chains.iter().enumerate() {
            let k = pick(&mut state, check.claims.len());
            let old = w.handle(json!({"op":"read","root":check.root,"id":"@1","revision":k+1}))?;
            assert_eq!(
                old[if index == 0 { "title" } else { "content" }],
                check.claims[k]
            );
            for j in 1..=2 {
                let report =
                    w.handle(json!({"op":"read","root":check.root,"id":format!("@{}",j+1)}))?;
                assert_eq!(
                    report["stale"],
                    j > check.valid_through,
                    "turn {turn}, chain {index}, step {j}"
                );
                assert_eq!(report["links"][0]["root"], check.root);
            }
        }
    }
    Ok(())
}

fn assert_blind(value: &Value) {
    match value {
        Value::Object(fields) => {
            for (key, child) in fields {
                assert!(
                    !matches!(
                        key.as_str(),
                        "agent"
                            | "team"
                            | "status"
                            | "validation"
                            | "check"
                            | "proofs"
                            | "eventsRequest"
                            | "browseRequest"
                    ),
                    "Review leaked {key}"
                );
                assert_blind(child);
            }
        }
        Value::Array(items) => items.iter().for_each(assert_blind),
        Value::String(s) => assert!(!s.contains("private-author") && s != "related"),
        _ => {}
    }
}

/// An editor changes a seen entry between pages. Browse must restart, but
/// the review in flight must finish on the original text even after restart.
#[test]
fn interleaved_browsing_and_blind_review_follow_distinct_snapshots() -> Result<()> {
    let project = tempfile::tempdir()?;
    let mut w = Workspace::open(project.path(), false)?;
    let root = w.handle(json!({"op":"open","objective":"Cases","agent":"private-author"}))?["root"]
        .clone();
    w.handle(json!({"op":"write","content":"Background","area":"History"}))?;
    let mut state = 741;
    let body = |n| format!("Case {n}\n{}", "α ≥ 2\t\"✅\"\\\n".repeat(135));
    let mut order = Vec::new();
    for n in 0..6 {
        let text = body(n);
        let doc = w.handle(json!({"op":"write","agent":"private-author","area":"Cases",
            "title":format!("Case {n}"),"content":text,"related":["@1"]}))?;
        order.insert(0, (doc["id"].clone(), 1usize, text));
    }
    for turn in 6..18 {
        let limit = 1 + pick(&mut state, 4);
        let first = w.handle(json!({"op":"search","root":root,"area":"Cases","limit":limit}))?;
        let selected = pick(&mut state, limit);
        let (id, revision, old) = order.remove(selected);
        let hit = &first["hits"][selected];
        assert_eq!(hit["pin"], json!({"root":root,"id":id,"revision":revision}));
        let review = w.handle(json!({"op":"context","id":id,"revision":revision,"review":true}))?;
        assert_blind(&review);
        let mut request = review["readRequest"].clone();
        let budget = 1024 + pick(&mut state, 1024);
        let chunk = 180 + pick(&mut state, 300);
        request["field"] = json!("content");
        request["limit"] = json!(chunk);
        request["budget"] = json!(budget);
        let mut page = w.handle(request)?;

        let text = body(turn);
        let edit = json!({"op":"write","agent":"private-author","id":id,"revision":revision,"content":text});
        w.handle(edit.clone())?;
        assert!(w.handle(edit).is_err());
        order.insert(0, (id.clone(), revision + 1, text));
        if turn % 4 == 2 {
            drop(w);
            w = Workspace::open(project.path(), false)?;
        }

        let mut content = String::new();
        loop {
            assert_blind(&page);
            assert_eq!(page["review"], true);
            assert_eq!(page["root"], root);
            assert_eq!(page["id"], id);
            assert_eq!(page["revision"], revision);
            assert_eq!(page["offset"], content.chars().count());
            assert!(page.to_string().chars().count() <= budget);
            let slice = page["text"].as_str().unwrap();
            assert!((1..=chunk).contains(&slice.chars().count()));
            content.push_str(slice);
            assert!(old.starts_with(&content));
            let Some(next) = page.get("pageRequest") else {
                break;
            };
            page = w.handle(next.clone())?;
        }
        assert_eq!(content, old);
        assert_eq!(w.handle(hit["readRequest"].clone())?["content"], old);

        let moved = w.handle(first["pageRequest"].clone())?;
        assert_eq!(moved["status"], "changed");
        let mut query = moved["restartRequest"].clone();
        for expected in order.chunks(limit) {
            let page = w.handle(query)?;
            let hits = page["hits"].as_array().unwrap();
            assert_eq!(hits.len(), expected.len());
            for (hit, (id, revision, _)) in hits.iter().zip(expected) {
                assert_eq!(hit["pin"], json!({"root":root,"id":id,"revision":revision}));
            }
            query = page["pageRequest"].clone();
        }
        assert!(query.is_null());
    }
    Ok(())
}

/// Dropping one attachment in a private, stopped fixture makes any attempt
/// to read another investigation's full body during discovery observable.
#[test]
fn discovery_and_title_matching_do_not_open_unselected_payloads() -> Result<()> {
    let project = tempfile::tempdir()?;
    let open = |title: &str| json!({"op":"open","objective":title});
    let w = Workspace::open(project.path(), false)?;
    let good = w.handle(open("Healthy"))?["root"].clone();
    let bad =
        w.handle(json!({"op":"open","objective":"Missing","content":"x".repeat(16000)}))?["root"]
            .clone();
    drop(w);
    let db = rusqlite::Connection::open(project.path().join(".propolis/workspace.sqlite3"))?;
    assert_eq!(db.execute("DELETE FROM attachments WHERE hash=(SELECT substr(data,2) FROM records WHERE root=?1 AND id=root AND revision=1)", [bad.as_str().unwrap()])?,1);
    drop(db);
    let w = Workspace::open(project.path(), false)?;
    assert_eq!(w.handle(json!({"op":"list"}))?["total"], 2);
    assert_eq!(w.handle(open("Healthy"))?["root"], good);
    assert_eq!(w.handle(json!({"root":good}))?["root"], good);
    assert!(w.handle(open("Missing")).is_err());
    assert!(w.handle(open("New"))?["root"].is_string());
    assert_eq!(w.handle(json!({"op":"list"}))?["total"], 3);
    w.handle(json!({"op":"write","id":good,"root":good,"revision":1,"title":" Missing "}))?;
    let err = w.handle(open("Missing")).unwrap_err();
    assert!(
        err.to_string().contains("Multiple investigations"),
        "{err:#}"
    );
    Ok(())
}
