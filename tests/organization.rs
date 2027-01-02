use anyhow::Result;
use propolis::Workspace;
use serde_json::json;

#[test]
fn proof_shortcuts_replace_only_their_own_links_in_place() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let root =
        w.handle(json!({"op":"open","objective":"Identity","formal":"True"}))?["root"].clone();
    w.handle(json!({"op":"write","lean":"def one := 1"}))?;
    w.handle(json!({"op":"write","lean":"def two := 2"}))?;
    w.handle(json!({"op":"write","formal":"1 = 1"}))?;
    // Link order need not match shortcut order, even within a group.
    let proof = w.handle(json!({"op":"write","lean":"intro h; trivial","links":[
        {"rel":"uses","id":"@2"},{"rel":"proves","id":root},
        {"rel":"requires","id":"@3"},{"rel":"uses","id":"@1"},{"rel":"related","id":"@3"}
    ]}))?;
    let id = &proof["id"];
    w.handle(json!({"op":"write","content":"Use the proof.","inputs":[id]}))?;
    let same = w.handle(json!({"op":"write","id":id,"revision":1,
        "name":proof["name"],"proves":root,"uses":["@2","@1"],"requires":["@3"]}))?;
    assert_eq!(same["kind"], "proof");
    assert_eq!(same["title"], proof["title"]);
    assert_eq!(same["links"], proof["links"]);
    assert_eq!(same["version"], 1);
    let changed = w.handle(json!({"op":"write","id":id,"revision":2,
        "uses":["@1"],"requires":[],"lean":"trivial"}))?;
    assert_eq!(changed["invalidated"], json!(["@5"]));
    assert_eq!(
        changed["links"],
        json!([proof["links"][3], proof["links"][1], proof["links"][4]])
    );
    let flipped = w.handle(json!({"op":"write","id":id,"revision":3,"refutes":"@3"}))?;
    assert_eq!(flipped["kind"], "proof");
    assert_eq!(flipped["links"][1]["rel"], "refutes");
    assert_eq!(flipped["links"][1]["id"], "@3");
    assert_eq!(flipped["links"].as_array().unwrap().len(), 3);
    let bare = w.handle(json!({"op":"write","id":id,"revision":4,"uses":[],"related":[]}))?;
    assert_eq!(bare["links"], json!([flipped["links"][1]]));
    assert_eq!(bare["version"], 5);
    let renamed = w.handle(json!({"op":"write","id":id,"revision":5,"name":"renamed"}))?;
    assert_eq!(renamed["version"], 6);
    let reset = w.handle(json!({"op":"write","id":id,"revision":6,"name":""}))?;
    assert_eq!(reset["version"], 7);
    assert_eq!(reset["name"], proof["name"]);
    let old = w.handle(json!({"op":"read","id":id,"revision":1}))?;
    assert_eq!(old["links"], proof["links"]);
    Ok(())
}

#[test]
fn shortcut_edits_preserve_pin_checks_and_reject_ambiguous_writes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let root =
        w.handle(json!({"op":"open","objective":"Identity","formal":"True"}))?["root"].clone();
    w.handle(json!({"op":"write","lean":"def one := 1"}))?;
    w.handle(json!({"op":"write","content":"Observation."}))?;
    w.handle(json!({"op":"write","content":"Argument.","inputs":["@2"]}))?;
    let prose =
        w.handle(json!({"op":"write","id":"@3","revision":1,"proves":root,"uses":["@2"]}))?;
    assert_eq!(prose["links"][0]["rel"], "input");
    let proof =
        w.handle(json!({"op":"write","id":"@3","revision":2,"lean":"trivial","uses":["@1"]}))?;
    assert_eq!(proof["kind"], "proof");
    assert_eq!(proof["links"][0]["rel"], "uses");
    assert_eq!(proof["links"][1]["rel"], "proves");
    w.handle(json!({"op":"write","id":"@1","revision":1,"lean":"def one := 1 + 0"}))?;
    for fields in [
        json!({"uses":["@1"]}),
        json!({"uses":[{"id":"@1","revision":1}]}),
        json!({"uses":[{"id":"@1","revision":2,"root":"wrong"}]}),
        json!({"uses":[{"id":"@1","revision":2},{"id":"@1","revision":2}]}),
        json!({"uses":[],"inputs":[]}),
        json!({"uses":[],"addLinks":[]}),
        json!({"uses":[],"removeLinks":[]}),
        json!({"uses":[],"links":[]}),
        json!({"uses":[],"proves":root,"refutes":root}),
    ] {
        let mut edit = json!({"op":"write","id":"@3","revision":3});
        edit.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        assert!(w.handle(edit.clone()).is_err(), "{edit}");
    }
    let updated = w.handle(json!({"op":"write","id":"@3","revision":3,
        "uses":[{"id":"@1","revision":2}]}))?;
    assert_eq!(updated["links"][0]["revision"], 2);
    assert_eq!(updated["links"][1], proof["links"][1]);
    Ok(())
}

#[test]
fn shortcuts_accept_reviewed_revisions_and_reject_concurrent_changes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let root = w.handle(json!({"op":"open","objective":"Identity","formal":"True"}))?;
    w.handle(json!({"op":"write","agent":"ada","title":"Premise","formal":"1 = 1"}))?;
    let hits = w.handle(json!({"op":"search","query":"Premise","projectFiles":false}))?;
    let pin = &hits["hits"][0]["pin"];
    assert_eq!(pin, &json!({"root":root["root"],"id":"@1","revision":1}));
    let proof = w.handle(json!({"op":"write","agent":"bob",
        "proves":{"id":root["root"],"revision":1},"requires":[pin],"lean":"intro h\ntrivial"}))?;
    assert_eq!(proof["links"][1]["revision"], 1);
    w.handle(json!({"op":"write","agent":"ada","id":"@1","revision":1,"formal":"1 = 2"}))?;
    for q in [
        json!({"op":"write","content":"Deduction","inputs":[pin]}),
        json!({"op":"write","content":"Deduction","uses":[pin]}),
        json!({"op":"write","content":"Refutation","refutes":pin}),
        json!({"op":"check","lean":"rfl","proves":pin}),
        json!({"op":"write","content":"Draft","inputs":[{"id":"@1"}]}),
        json!({"op":"write","content":"Draft","inputs":[{"id":"@1","revision":2,"typo":true}]}),
    ] {
        assert!(w.handle(q).is_err());
    }
    assert!(
        w.handle(json!({"op":"write","inputs":["@1"],"content":"Unreviewed replacement"}))
            .is_err()
    );
    let note = w.handle(
        json!({"op":"write","inputs":[{"id":"@1","revision":2}],"content":"New observation"}),
    )?;
    assert_eq!(note["id"], "@3");
    assert_eq!(note["links"][0]["revision"], 2);
    Ok(())
}

#[test]
fn scoped_pins_reject_other_investigations_even_when_local_ids_match() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let a = w.handle(json!({"op":"open","objective":"Left"}))?["root"].clone();
    let b = w.handle(json!({"op":"open","objective":"Right"}))?["root"].clone();
    w.handle(json!({"op":"write","root":a,"content":"n > 10"}))?;
    w.handle(json!({"op":"write","root":b,"content":"n > 2"}))?;
    let left = w.handle(json!({"op":"search","root":a,"kind":"document"}))?;
    let pin = &left["hits"][0]["pin"];
    let note = w.handle(json!({"op":"write","root":a,"content":"Hence n > 9","inputs":[pin]}))?;
    assert_eq!(note["links"][0]["root"], a);
    let right = w.handle(json!({"op":"write","root":b,"content":"Hence n > 1",
        "inputs":[{"id":"@1","revision":1}]}))?;
    for attempt in [
        json!({"op":"write","root":b,"content":"Hence n > 9","inputs":[pin]}),
        json!({"op":"write","root":b,"content":"Hence n > 9","uses":[pin]}),
        json!({"op":"run","root":b,"javascript":"console.log(0)","inputs":[pin],"scratch":true}),
        json!({"op":"write","root":b,"id":"@2","revision":1,"links":note["links"]}),
        json!({"op":"write","root":b,"id":"@2","revision":1,"removeLinks":note["links"]}),
        json!({"op":"write","root":b,"id":"@2","revision":1,"addLinks":[{"rel":"related","root":a,"id":"@1","revision":1}]}),
    ] {
        let error = w.handle(attempt).unwrap_err();
        assert!(
            error.to_string().contains("another investigation"),
            "{error:#}"
        );
    }
    let same =
        w.handle(json!({"op":"write","root":b,"id":"@2","revision":1,"links":right["links"]}))?;
    assert_eq!(same["links"], right["links"]);
    assert_eq!(same["revision"], 2);
    Ok(())
}

#[test]
fn narrowing_an_experiment_invalidates_prose_that_uses_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let root = w.handle(json!({"op":"open","objective":"Cases through five","formal":"True"}))?;
    let run = w.handle(json!({"op":"run","python":"print(list(range(3, 6)))"}))?;
    let note = w.handle(json!({"op":"write","content":"Covers 3, 4 and 5.","uses":[run["id"]]}))?;
    assert_eq!(note["links"][0]["rel"], "input");
    let argument = w.handle(json!({"op":"write","proves":root["root"],
        "content":"By enumeration.","uses":[note["id"]]}))?;
    let background =
        w.handle(json!({"op":"write","content":"Try larger cases.","related":[run["id"]]}))?;
    assert!(
        w.handle(json!({"op":"write","proves":root["root"],
        "lean":"trivial","uses":[run["id"]]}))
            .is_err()
    );

    w.handle(
        json!({"op":"write","id":run["id"],"revision":1,"content":"print(list(range(3, 5)))"}),
    )?;
    let rerun = w.handle(json!({"op":"run","id":run["id"],"revision":2}))?;
    assert_eq!(rerun["status"], "finished");
    for record in [note, argument] {
        assert_eq!(
            w.handle(json!({"op":"read","id":record["id"]}))?["stale"],
            true
        );
    }
    assert_eq!(
        w.handle(json!({"op":"read","id":background["id"]}))?["stale"],
        false
    );
    Ok(())
}

#[test]
fn a_document_can_gain_and_lose_a_conclusion_without_changing_its_public_kind() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let root = w.handle(json!({"op":"open","objective":"Cases","formal":"True"}))?["root"].clone();
    w.handle(json!({"op":"write","formal":"False"}))?;
    let doc = w.handle(json!({"op":"write","content":"By contradiction.",
        "proves":root,"requires":["@1"],"related":["@1"]}))?;
    w.handle(json!({"op":"write","content":"Follow-up","inputs":["@2"]}))?;
    let links = &doc["links"];
    let err = w
        .handle(json!({"op":"write","id":"@2","revision":1,
        "removeLinks":[links[0]]}))
        .unwrap_err();
    assert!(err.to_string().contains("requires"), "{err}");
    let note = w.handle(json!({"op":"write","id":"@2","revision":1,
        "removeLinks":[links[0], links[1]]}))?;
    assert_eq!(note["kind"], "document");
    assert_eq!(note["links"], json!([links[2]]));
    assert_eq!(note["invalidated"], json!(["@3"]));
    w.handle(json!({"op":"write","id":"@2","revision":2,"refutes":"@1"}))?;
    let cleared = w.handle(json!({"op":"write","id":"@2","revision":3,"links":[]}))?;
    assert_eq!(cleared["kind"], "document");
    assert_eq!(cleared["content"], doc["content"]);
    assert!(cleared.get("links").is_none());

    w.handle(json!({"op":"write","title":"Proof","lean":"trivial","proves":root}))?;
    let err = w
        .handle(json!({"op":"write","id":"@4","revision":1,"links":[]}))
        .unwrap_err();
    assert!(err.to_string().contains("goal"), "{err}");
    Ok(())
}

#[test]
fn prose_link_edits_resolve_aliases_before_matching_pins() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    w.handle(json!({"op":"open","objective":"Evidence"}))?;
    w.handle(json!({"op":"write","content":"Observation"}))?;
    let note = w.handle(json!({"op":"write","content":"Deduction","inputs":["@1"]}))?;
    let link = json!({"rel":"uses","id":"@1","revision":1});
    let same = w.handle(json!({"op":"write","id":"@2","revision":1,"links":[link]}))?;
    assert_eq!(same["links"], note["links"]);
    assert_eq!(same["version"], 1);
    for duplicate in [
        json!({"op":"write","content":"Twice","uses":["@1"],"inputs":["@1"]}),
        json!({"op":"write","id":"@2","revision":2,"addLinks":[link]}),
    ] {
        assert!(w.handle(duplicate).is_err());
    }
    w.handle(json!({"op":"write","id":"@2","revision":2,"removeLinks":[link]}))?;
    let added = w.handle(json!({"op":"write","id":"@2","revision":3,"addLinks":[link]}))?;
    assert_eq!(added["links"], note["links"]);
    assert!(
        w.handle(json!({"op":"write","language":"python",
        "content":"print(1)","uses":["@1"]}))
            .is_err()
    );

    // Replacing a note with a Lean declaration changes how new links are interpreted.
    let helper = w.handle(json!({"op":"write","lean":"def x := 1"}))?;
    let formal = w.handle(json!({"op":"write","id":"@2","revision":4,
        "lean":"def y := x","links":[{"rel":"uses","id":helper["id"]}]}))?;
    assert_eq!(formal["links"][0]["rel"], "uses");
    Ok(())
}

#[test]
fn independent_review_preserves_claim_titles_and_conditional_obligations() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let root = w.handle(json!({"op":"open","objective":"Consequences"}))?["root"].clone();
    w.handle(json!({"op":"write","kind":"statement","title":"n > 1"}))?;
    w.handle(json!({"op":"write","kind":"statement","title":"n > 10"}))?;
    w.handle(json!({"op":"write","agent":"author","proves":"@1","requires":["@2"],"content":"By transitivity."}))?;
    w.handle(
        json!({"op":"write","proves":root,"inputs":["@3"],"content":"Use the previous result."}),
    )?;
    let claim = w.handle(json!({"op":"context","id":"@3","review":true,"revision":1}))?;
    assert_eq!(claim["inputs"][0]["title"], "n > 1");
    assert_eq!(claim["inputs"][1]["title"], "n > 10");
    let review = w.handle(json!({"op":"context","id":"@4","review":true,"revision":1}))?;
    let links = &review["inputs"][0]["links"];
    assert_eq!(links[0]["rel"], "proves");
    assert_eq!(links[1]["rel"], "requires");
    assert_eq!(links[1]["root"], root);
    assert_eq!(links[1]["readRequest"]["review"], true);
    let premise = w.handle(links[1]["readRequest"].clone())?;
    assert_eq!(premise["title"], "n > 10");
    assert!(premise["agent"].is_null() && review["inputs"][0]["agent"].is_null());
    Ok(())
}

#[test]
fn failed_program_output_is_not_offered_as_complete_review_evidence() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    w.handle(json!({"op":"open","objective":"Cases"}))?;
    let run = w.handle(json!({"op":"run","scope":"n=1",
        "javascript":"console.log('pass'); process.exitCode=1;"}))?;
    assert_eq!(run["status"], "failed");
    assert_eq!(run["result"]["output"].as_str().unwrap().trim(), "pass");
    assert!(
        w.handle(json!({"op":"write","content":"Unsupported","uses":[run["id"]]}))
            .is_err()
    );
    let review = w.handle(json!({"op":"context","id":run["id"],"revision":1,"review":true}))?;
    assert!(review["focus"]["output"].is_null());
    let mut read = review["readRequest"].clone();
    assert!(w.handle(read.clone())?["result"]["output"].is_null());
    read["field"] = json!("output");
    assert!(w.handle(read).is_err());
    Ok(())
}

#[test]
fn an_overfull_context_recovers_every_change_from_the_incoming_cursor() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let opened = w.handle(json!({"op":"open","objective":"Burst","budget":131072}))?;
    for n in 1..=50 {
        w.handle(json!({"op":"write","content":format!("Observation {n}")}))?;
    }
    let summary = w.handle(opened["nextRequest"].clone())?;
    assert_eq!(summary["truncated"], true);
    assert_eq!(summary["changesTruncated"], true);
    assert_eq!(summary["changes"].as_array().unwrap().len(), 40);
    assert_eq!(summary["eventsRequest"]["since"], opened["cursor"]);
    assert!(summary["nextRequest"].is_null());
    let changes = w.handle(summary["eventsRequest"].clone())?;
    assert_eq!(changes["events"].as_array().unwrap().len(), 50);
    assert_eq!(changes["events"][0]["id"], "@1");
    assert_eq!(changes["cursor"], summary["cursor"]);
    Ok(())
}

#[test]
fn a_short_context_does_not_skip_changes_inside_the_event_window() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let opened = w.handle(json!({"op":"open","objective":"Burst","budget":2048}))?;
    for n in 1..=20 {
        w.handle(json!({"op":"write","content":format!("Observation {n}")}))?;
    }
    let summary = w.handle(opened["nextRequest"].clone())?;
    assert!(summary.to_string().chars().count() <= 2048);
    assert_eq!(summary["truncated"], true);
    assert_eq!(summary["changesTruncated"], true);
    assert!(summary["nextRequest"].is_null());
    assert_eq!(summary["eventsRequest"]["since"], opened["cursor"]);
    let feed = w.handle(summary["eventsRequest"].clone())?;
    assert_eq!(feed["events"].as_array().unwrap().len(), 20);
    assert_eq!(feed["cursor"], summary["cursor"]);
    Ok(())
}

#[test]
fn independent_review_stays_redacted_across_pages_and_edits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), false)?;
    let root = w.handle(json!({"op":"open","agent":"creator","objective":"Consecutive sums"}))?;
    let content = "Pair the terms. ".repeat(520);
    w.handle(json!({"op":"write","agent":"commentator","content":"Previous opinion"}))?;
    let note = w.handle(json!({"op":"write","agent":"author","proves":root["root"],
        "related":["@1"],"title":"Pairing","content":content}))?;
    let request = json!({"op":"context","review":true,"id":note["id"],"revision":1});
    let review = w.handle(request.clone())?;
    assert_eq!(review["focus"]["links"][0]["readRequest"]["review"], true);
    assert_eq!(review["objectiveRequest"]["review"], true);
    assert_eq!(review["readRequest"]["review"], true);
    let first = w.handle(review["readRequest"].clone())?;
    let mut next = first["pageRequest"].clone();
    let mut collected = first["content"].as_str().unwrap_or_default().to_owned();
    w.handle(json!({"op":"write","id":note["id"],"revision":1,"content":"Changed draft"}))?;
    assert!(w.handle(request).is_err());
    let detail = w.handle(first["detailRequest"].clone())?;
    assert_eq!(detail["content"], content);
    assert_eq!(detail["links"].as_array().unwrap().len(), 1);
    let mut replies = vec![first, detail, w.handle(review["objectiveRequest"].clone())?];
    while !next.is_null() {
        assert_eq!(next["revision"], 1);
        assert_eq!(next["review"], true);
        let page = w.handle(next)?;
        collected.push_str(page["text"].as_str().unwrap());
        next = page["pageRequest"].clone();
        replies.push(page);
    }
    assert_eq!(collected, content);
    for reply in replies {
        assert_eq!(reply["review"], true);
        for excluded in [
            "agent",
            "status",
            "team",
            "check",
            "proofs",
            "eventsRequest",
        ] {
            assert!(reply.get(excluded).is_none(), "{excluded} leaked");
        }
    }
    Ok(())
}

#[test]
fn independent_review_includes_small_program_results_without_diagnostics() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), false)?;
    w.handle(json!({"op":"open","objective":"Boundary"}))?;
    let run = w.handle(json!({"op":"run","agent":"tester","scope":"n = 1",
        "python":"import sys\nprint(1)\nprint('prior opinion', file=sys.stderr)"}))?;
    let note =
        w.handle(json!({"op":"write","inputs":[run["id"]],"content":"Check the boundary."}))?;
    let review = w.handle(json!({"op":"context","review":true,"id":note["id"],"revision":1}))?;
    assert_eq!(review["inputs"][0]["scope"], "n = 1");
    assert_eq!(review["inputs"][0]["output"].as_str().unwrap().trim(), "1");
    let follow = w.handle(review["focus"]["links"][0]["readRequest"].clone())?;
    assert_eq!(follow["result"]["output"].as_str().unwrap().trim(), "1");
    assert!(follow["result"].get("stderr").is_none());
    assert!(follow["job"].get("status").is_none());
    assert!(follow.get("agent").is_none());
    Ok(())
}

#[test]
fn agents_share_areas_without_moving_or_invalidating_existing_work() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let root = w.handle(json!({"op":"open","objective":"Odd sums","agent":"lead"}))?;
    let plan = w.handle(json!({"op":"write","area":"Pairing","agent":"alice",
        "content":"## Pair the ends\nWatch the middle term."}))?;
    assert_eq!(plan["title"], "Pair the ends");
    let lemma = w.handle(json!({"op":"write","agent":"bob","title":"Odd middle term",
        "related":["@1"],"formal":"1 = 1"}))?;
    assert_eq!(lemma["area"], "Pairing");
    let proof = w.handle(
        json!({"op":"write","agent":"carol","kind":"proof","proves":"@2","content":"rfl"}),
    )?;
    assert_eq!(proof["area"], "Pairing");
    assert_eq!(proof["title"], "Proof attempt · Odd middle term");
    assert_eq!(proof["agent"], "carol");
    let note = w.handle(json!({"op":"write","agent":"alice",
        "related":["@1","@3"],"title":"Middle term remains","content":"Check @3."}))?;
    assert_eq!(note["area"], "Pairing");
    let resume = w.handle(json!({}))?;
    assert!(resume["changes"].is_null());
    assert!(resume["focus"].is_null());
    assert_eq!(resume["areas"][0]["records"], 4);
    let focused = w.handle(resume["areas"][0]["contextRequest"].clone())?;
    assert_eq!(focused["notes"][0]["id"], note["id"]);
    assert_eq!(focused["notes"][0]["agent"], "alice");
    let next = &focused["notes"][0]["links"][0]["readRequest"];
    let first = w.handle(next.clone())?;
    assert_eq!(first["id"], "@1");
    assert_eq!(first["revision"], plan["revision"]);
    let moved = w.handle(json!({"op":"write","id":"@1","revision":1,"area":"Bounds"}))?;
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
    let row = snapshot["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "@3")
        .unwrap();
    assert_eq!(row["area"], "Pairing");
    assert_eq!(row["agent"], "carol");
    assert_eq!(row["links"][0]["id"], "@2");
    Ok(())
}

#[test]
fn new_work_follows_the_common_mathematical_branch_without_being_moved_by_citations() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    w.handle(json!({"op":"open","objective":"Packing and covering"}))?;
    let upper = w.handle(json!({"op":"write","agent":"ada","content":"Upper bound",
        "area":"  Graph   theory  /  Packing / Upper  "}))?;
    assert_eq!(upper["area"], "Graph theory / Packing / Upper");
    w.handle(json!({"op":"write","agent":"lin","content":"Lower bound",
        "area":"graph theory / packing / Lower"}))?;
    w.handle(json!({"op":"write","content":"Background","area":"Enumeration"}))?;

    let bounds = w.handle(json!({"op":"write","content":"Combine bounds",
        "uses":["@1","@2"],"related":["@3"]}))?;
    assert_eq!(bounds["area"], "Graph theory / Packing");
    let claim = w.handle(json!({"op":"write","content":"Special case",
        "uses":["@1"],"related":["@3"]}))?;
    assert_eq!(claim["area"], upper["area"]);
    let cross = w.handle(json!({"op":"write","content":"Distinct lines of inquiry",
        "uses":["@1","@3"],"related":["@2"],"detail":true}))?;
    assert_eq!(cross["area"], "");

    let edited = w.handle(json!({"op":"write","id":bounds["id"],"revision":1,
        "links":[{"id":"@3","rel":"input"}],"content":"Switch technique"}))?;
    assert_eq!(edited["area"], bounds["area"]);
    let moved = w.handle(json!({"op":"write","id":bounds["id"],"revision":2,
        "area":"  Enumeration  /  Tests  "}))?;
    assert_eq!(moved["area"], "Enumeration / Tests");
    assert_eq!(moved["version"], edited["version"]);
    Ok(())
}

#[test]
fn inheritance_uses_whole_area_segments_and_respects_an_explicit_opt_out() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    w.handle(json!({"op":"open","objective":"Quotients"}))?;
    w.handle(json!({"op":"write","content":"First","area":"A/B / Lemmas"}))?;
    w.handle(json!({"op":"write","content":"Second","area":"A/C / Lemmas"}))?;
    w.handle(json!({"op":"write","content":"Third","area":"A/B / Lemmas / Examples"}))?;
    for (uses, expected) in [
        (json!(["@1", "@2"]), ""),
        (json!(["@1", "@3"]), "A/B / Lemmas"),
        (json!(["@3", "@1"]), "A/B / Lemmas"),
    ] {
        let result = w.handle(json!({"op":"write","content":"Comparison","uses":uses,
            "detail":true}))?;
        assert_eq!(result["area"], expected);
    }
    let ungrouped = w.handle(json!({"op":"write","content":"Independent",
        "area":" ","uses":["@1"],"detail":true}))?;
    assert_eq!(ungrouped["area"], "");
    Ok(())
}

#[test]
fn a_team_can_resume_all_six_areas_from_the_default_overview() -> Result<()> {
    let project = tempfile::tempdir()?;
    let w = Workspace::open(project.path(), true)?;
    w.handle(json!({"op":"open","objective":"Odd squares"}))?;
    for n in 0..24 {
        w.handle(json!({
            "op":"write","agent":format!("author-{}", n%8),"area":format!("Area {}", n%6),
            "title":format!("Case {n}"), "content":"A".repeat(2048)
        }))?;
    }
    let summary = w.handle(json!({}))?;
    assert!(summary.to_string().chars().count() <= 4096);
    assert_eq!(summary["areaCount"], 6);
    let areas = summary["areas"].as_array().unwrap();
    assert_eq!(areas.len(), 6);
    for area in areas {
        let focused = w.handle(area["contextRequest"].clone())?;
        assert_eq!(area["records"], 4);
        let notes = focused["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 4);
        assert!(notes.iter().all(|r| r["area"] == area["area"]));
        assert_eq!(notes[0]["truncated"], true);
        let full = w.handle(notes[0]["readRequest"].clone())?;
        assert_eq!(full["content"], "A".repeat(2048));
    }
    Ok(())
}

#[test]
fn a_shared_cursor_keeps_each_area_quiet_without_losing_events() -> Result<()> {
    let project = tempfile::tempdir()?;
    let w = Workspace::open(project.path(), true)?;
    w.handle(json!({"op":"open","objective":"Odd squares"}))?;
    w.handle(json!({"op":"write","agent":"one","area":"Parity","content":"First"}))?;
    let initial = w.handle(json!({"area":"Parity"}))?;
    for revision in 1..=2 {
        w.handle(json!({"op":"write","id":"@1","revision":revision,"append":"\nMore."}))?;
    }
    w.handle(json!({"op":"write","agent":"two","area":"Bounds","content":"Unrelated"}))?;

    let preview = w.handle(initial["nextRequest"].clone())?;
    assert_eq!(preview["changes"].as_array().unwrap().len(), 1);
    assert_eq!(preview["changes"][0]["id"], "@1");
    assert_eq!(preview["changes"][0]["revision"], 3);
    let exact = w.handle(preview["changes"][0]["readRequest"].clone())?;
    assert_eq!(exact["revision"], 3);
    assert_eq!(exact["id"], "@1");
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
fn live_replies_surface_saved_work_without_changing_exact_reads() -> Result<()> {
    let project = tempfile::tempdir()?;
    let w = Workspace::open(project.path(), true)?;
    w.handle(json!({"op":"open","objective":"Odd squares"}))?;
    let draft = w.handle(json!({"op":"write","agent":"ada","content":"Original approach"}))?;
    let alice = w.handle(json!({"op":"write","agent":"alice","content":"Try pairing."}))?;
    let bob = w.handle(json!({"op":"write","agent":"bob","content":"Try factoring."}))?;
    let latest = w.handle(json!({"op":"write","agent":"bob","content":"Case two."}))?;
    let update = w.handle(json!({
        "op":"write","agent":"ada","id":draft["id"],"revision":1,"title":"Reconsider"
    }))?;
    let live = w.handle(json!({"op":"read","agent":"ada","id":draft["id"],"budget":1024}))?;
    assert_eq!(live["team"], update["team"]);
    assert_eq!(live["team"].as_array().unwrap().len(), 2);
    assert_eq!(live["team"][0]["agent"], "bob");
    assert_eq!(live["team"][0]["readRequest"]["id"], latest["id"]);
    assert_eq!(live["team"][1]["readRequest"]["id"], alice["id"]);
    assert!(live.to_string().chars().count() <= 1024);

    std::thread::scope(|scope| -> Result<()> {
        let watch = scope.spawn(|| w.handle(live["eventsRequest"].clone()));
        let changed = w.handle(
            json!({"op":"write","agent":"ada","id":latest["id"],"revision":1,"content":"Updated."}),
        )?;
        let feed = watch.join().unwrap()?;
        assert_eq!(
            feed["events"][0]["readRequest"]["revision"],
            changed["revision"]
        );
        assert_eq!(feed["nextRequest"], changed["eventsRequest"]);
        Ok(())
    })?;
    let exact = w.handle(live["team"][0]["readRequest"].clone())?;
    assert_eq!(exact["content"], "Case two.");
    assert_eq!(exact["status"], "historical");
    assert!(exact["team"].is_null() && exact["eventsRequest"].is_null());
    let fresh = w.handle(json!({"op":"read","id":draft["id"],"agent":"ada"}))?;
    assert_eq!(fresh["team"][0]["readRequest"]["id"], bob["id"]);
    for q in [
        json!({"op":"read","id":draft["id"],"revision":2}),
        json!({"op":"read","id":draft["id"],"detail":true}),
        json!({"op":"read","id":draft["id"],"field":"content"}),
        json!({"op":"context","id":draft["id"],"review":true}),
    ] {
        let reply = w.handle(q)?;
        assert!(reply["team"].is_null() && reply["eventsRequest"].is_null());
    }
    Ok(())
}

#[test]
fn follow_a_busy_investigation_by_cursor_instead_of_guessing_the_next_id() -> Result<()> {
    let project = tempfile::tempdir()?;
    let w = Workspace::open(project.path(), false)?;
    let opened =
        w.handle(json!({"op":"open","objective":"Odd squares","content":"x".repeat(900)}))?;
    let root = &opened["root"];
    assert!(opened.get("eventsRequest").is_none() && opened.get("browseRequest").is_none());
    let detailed = w.handle(json!({"root":root,"detail":true,"since":opened["cursor"]}))?;
    assert_eq!(detailed["eventsRequest"]["since"], opened["cursor"]);
    assert_eq!(detailed["browseRequest"]["op"], "search");
    let other = w.handle(json!({"op":"open","objective":"Another investigation"}))?;
    let quiet =
        w.handle(json!({"op":"write","root":root,"agent":"ada","content":"Try induction."}))?;
    for n in 2..=39 {
        w.handle(json!({"op":"write","root":root,"agent":"bob","content":format!("Case {n}")}))?;
    }
    let small = w.handle(json!({"root":root,"budget":1024}))?;
    assert!(small.to_string().chars().count() <= 1024);
    assert_eq!(small["eventsRequest"]["root"], *root);
    let busy = w.handle(json!({"root":root}))?;
    assert_eq!(busy["notes"][0]["id"], "@39");
    assert_eq!(busy["notes"][1]["id"], quiet["id"]);
    let watch = &busy["eventsRequest"];
    assert!(watch["waitMs"].as_u64().unwrap() > 0);
    for op in ["read", "context"] {
        let err = w
            .handle(json!({"op":op,"root":root,"id":"@40"}))
            .unwrap_err();
        let recovery = propolis::diagnostic(err);
        assert_eq!(recovery["code"], "unknown_record");
        assert_eq!(recovery["next"], busy["browseRequest"]);
    }
    assert_eq!(
        w.handle(busy["browseRequest"].clone())?["hits"][0]["id"],
        "@39"
    );

    let mut request = watch.clone();
    request["limit"] = json!(1);
    request["waitMs"] = json!(0);
    w.handle(json!({"op":"write","root":other["root"],"content":"Not shared."}))?;
    let idle = w.handle(request.clone())?;
    assert_eq!(idle["events"], json!([]));
    assert_eq!(idle["nextRequest"], request);
    let edit = w.handle(json!({"op":"write","root":root,"agent":"ada",
        "id":quiet["id"],"revision":1,"content":"Try pairing instead."}))?;
    let new = w.handle(json!({"op":"write","root":root,"agent":"bob","content":"Case 40"}))?;
    let page = w.handle(idle["nextRequest"].clone())?;
    assert_eq!(page["events"].as_array().unwrap().len(), 1);
    assert_eq!(
        page["events"][0]["readRequest"]["revision"],
        edit["revision"]
    );
    let next = w.handle(page["nextRequest"].clone())?;
    assert_eq!(next["events"][0]["readRequest"]["id"], new["id"]);
    assert_eq!(next["nextRequest"]["since"], next["cursor"]);
    assert_eq!(w.handle(next["nextRequest"].clone())?["events"], json!([]));
    Ok(())
}

#[test]
fn review_follows_the_premise_used_even_after_a_change() -> Result<()> {
    let project = tempfile::tempdir()?;
    let w = Workspace::open(project.path(), true)?;
    let task = w.handle(json!({"op":"open","objective":"An implication","formal":"True"}))?;
    let premise = w.handle(json!({"op":"write","formal":"1 = 1","title":"Original condition"}))?;
    let attempt = w.handle(json!({"op":"write","agent":"prover","proves":task["root"],
        "requires":[premise["id"]],"lean":"intro h\ntrivial"}))?;
    w.handle(json!({"op":"write","related":[attempt["id"]],"content":"I approve this."}))?;
    let request = json!({"op":"context","id":attempt["id"],"review":true});
    let current = w.handle(request.clone())?;
    assert_eq!(current["target"], "True");
    assert_eq!(current["inputs"][0]["formal"], "1 = 1");
    assert_eq!(current["focus"]["content"], "intro h\ntrivial");
    assert!(current["focus"]["status"].is_null());
    assert!(!current.to_string().contains("prover"));
    assert!(!current.to_string().contains("I approve this."));
    w.handle(json!({"op":"write","id":premise["id"],"revision":1,"formal":"1 = 2"}))?;
    let old = w.handle(request)?;
    assert!(old["inputs"].is_null());
    assert!(!old.to_string().contains("1 = 2"));
    let pin = old["focus"]["links"]
        .as_array()
        .unwrap()
        .iter()
        .find(|link| link["rel"] == "requires")
        .unwrap();
    assert_eq!(pin["changed"], true);
    let historical = w.handle(pin["readRequest"].clone())?;
    assert_eq!(historical["formal"], "1 = 1");
    assert_eq!(historical["revision"], 1);
    let context = w.handle(json!({"op":"context","id":premise["id"]}))?;
    assert_eq!(context["impact"]["downstream"], 1);
    assert_eq!(context["needsAttention"][0]["id"], attempt["id"]);
    Ok(())
}

#[test]
fn generated_titles_identify_code_without_claiming_success() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    w.handle(json!({"op":"open","objective":"Compare definitions"}))?;
    let program = w.handle(
        json!({"op":"write","language":"python","content":"for i in range(5):\n    print(i)"}),
    )?;
    assert_eq!(program["title"], "Python experiment @1");
    let defs = w.handle(json!({"op":"write","lean":"import Init\ndef witness := 1"}))?;
    assert_eq!(defs["title"], "Lean declarations · witness");
    let goal = w.handle(json!({"op":"write","formal":"1 = 2"}))?;
    let proof =
        w.handle(json!({"op":"write","kind":"proof","refutes":goal["id"],"content":"by decide"}))?;
    assert_eq!(proof["title"], "Refutation attempt · 1 = 2");
    let title = w.handle(
        json!({"op":"write","title":"Parity","language":"rust","content":"fn main() {}"}),
    )?;
    assert_eq!(title["title"], "Parity");
    Ok(())
}
