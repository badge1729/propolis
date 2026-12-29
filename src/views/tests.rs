use super::*;
use std::fs;
use tempfile::tempdir;

fn example() -> Vec<Value> {
    vec![
        json!({"id":"root","kind":"problem","title":"Odd squares","formal":"∀ k : Nat, (2*k+1)^2 % 8 = 1","revision":2,"version":1,"status":"open"}),
        json!({"id":"@1","kind":"statement","title":"Parity","version":1,"revision":2,"status":"open","formal":"∀ n : Nat, n*(n+1)%2 = 0"}),
        json!({"id":"@2","kind":"proof","status":"conditional","version":1,"revision":1,
            "content":"intro h n\nhave e := h n\nomega","links":[
                {"id":"root","rel":"proves","version":1,"revision":1},{"id":"@1","rel":"requires","version":1,"revision":1}]}),
        json!({"id":"@3","kind":"observation","area":"Parity","agent":"anne","status":"saved","version":1,"revision":1,
            "content":"Even factors can yield 0 modulo 8.","tag":"negative","scope":"integer products","links":[{"id":"@4","rel":"related"}]}),
        json!({"id":"@4","kind":"review","status":"saved","version":1,"agent":"bill","tag":"gap","links":[{"id":"@3","rel":"reviews"}]}),
        json!({"id":"@5","kind":"experiment","status":"saved","language":"python","revision":2,"version":2,"legacy_result":{"output":"Tested thirty cases\nSquare checks passed."}}),
        json!({"id":"@6","kind":"definition","status":"checked","version":1,"revision":3,
            "title":"Fact","content":"theorem consecutive_even : True := trivial",
            "check":{"exports":[{"name":"Arithmetic.consecutive_even","line":1}],"source":"Exclude this source"},
            "links":[{"id":"@5","rel":"inspired_by","revision":1,"version":1}]}),
        json!({"id":"@7","kind":"argument","status":"saved","content":"Use modular arithmetic","links":[{"id":"root","rel":"proves","revision":1,"version":1}]}),
    ].into_iter().map(|mut r| {r["root"]=json!("root");r}).collect()
}

#[test]
fn proof_graph_exposes_alternatives_and_obligations() -> Result<()> {
    let records = example();
    let q = json!({"op":"graph","root":"root","layer":"proof","id":"root","depth":2});
    let view = query(Path::new("."), &q, &records, &[])?;
    assert_eq!(view["total"], 4);
    assert_eq!(view["nodes"][0]["operator"], "or");
    assert_eq!(view["nodes"][1]["operator"], "and");
    assert!(array(&view, "edges").iter().any(|e| e["rel"] == "requires"
        && e["to"] == "@1"
        && e["from"] == "@2"
        && e["stale"] != true));
    let q = json!({"op":"graph","root":"root","layer":"research","id":"@3"});
    let view = query(Path::new("."), &q, &records, &[])?;
    assert_eq!(view["total"], 2);
    assert_eq!(array(&view, "edges").len(), 2);
    Ok(())
}

#[test]
fn context_separates_opinion_evidence_and_scope() -> Result<()> {
    let records = example();
    let events = [
        json!({"seq":22,"id":"@2","status":"submitted"}),
        json!({"seq":28,"id":"@5","status":"saved"}),
    ];
    let q = json!({"op":"context","root":"root","id":"@1","since":22});
    let c = query(Path::new("."), &q, &records, &events)?;
    assert_eq!(c["status"], "open");
    assert_eq!(c["focus"]["formal"], records[1]["formal"]);
    assert_eq!(c["negativeFindings"][0]["scope"], "integer products");
    assert_eq!(c["reviews"][0]["evidence"], "opinion");
    assert_eq!(c["experiments"][0]["evidence"], "archived experiment");
    assert!(
        array(&c, "alternatives")
            .iter()
            .any(|a| a["links"][1]["status"] == "open")
    );
    assert_eq!(c["nextRequest"]["since"], 28);
    assert_eq!(array(&c, "changes").len(), 1);
    let caught_up = query(
        Path::new("."),
        &json!({"op":"context","root":"root","since":33}),
        &records,
        &events,
    )?;
    assert_eq!(caught_up["nextRequest"]["since"], 33);
    assert!(caught_up["changes"].is_null());
    Ok(())
}

#[test]
fn setbacks_are_visible_without_hiding_job_or_stale_warnings() -> Result<()> {
    let mut records = example();
    for (id, tag, status) in [
        ("@8", "negative", "saved"),
        ("@9", "Dead end", "saved"),
        ("@10", "gap", "stale"),
        ("@11", "counterexample", "running"),
    ] {
        records.push(
            json!({"id":id, "kind":"approach", "root":"root", "revision":1,
            "tag":tag, "scope":"odd n", "status":status, "content":"Fails at 3"}),
        );
    }
    records.push(
        json!({"id":"@12","kind":"approach","root":"root","status":"saved",
        "links":[{"rel":"blocks","id":"@1"}]}),
    );
    let c = query(
        Path::new("."),
        &json!({"op":"context","root":"root"}),
        &records,
        &[],
    )?;
    let negatives: HashSet<_> = array(&c, "negativeFindings")
        .iter()
        .map(|r| text(r, "id"))
        .collect();
    assert_eq!(negatives, HashSet::from(["@3", "@8", "@9", "@12"]));
    assert_eq!(c["negativeFindings"][0]["kind"], "document");
    assert_eq!(c["negativeFindings"][0]["role"], "approach");
    assert_eq!(c["active"][0]["id"], "@11");
    assert_eq!(c["needsAttention"][0]["id"], "@10");
    assert_eq!(c["reviews"][0]["evidence"], "opinion");
    Ok(())
}

#[test]
fn fixed_problem_inputs_retain_historical_revision_and_ignore_old_labels() -> Result<()> {
    let mut records = example();
    records[0]["links"] = json!([{"id":"@6","revision":1,"version":1,"rel":"uses",
        "pinned":true,"status":"repair","title":"old label","stale":true}]);
    records[6]["version"] = json!(2);
    let context = query(
        Path::new("."),
        &json!({"op":"context","root":"root"}),
        &records,
        &[],
    )?;
    let input = &context["targetInputs"][0];
    assert_eq!(
        input["readRequest"],
        json!({"op":"read","root":"root","id":"@6","revision":1})
    );
    assert!(input["stale"].is_null() && input["title"].is_null() && input["status"].is_null());
    let graph = query(
        Path::new("."),
        &json!({"op":"graph","root":"root","layer":"proof"}),
        &records,
        &[],
    )?;
    let edge = array(&graph, "edges")
        .iter()
        .find(|e| e["to"] == "@6")
        .unwrap();
    assert_eq!(edge["pinned"], true);
    assert_eq!(edge["revision"], 1);
    assert!(edge["stale"].is_null() && edge["changed"].is_null());
    let hits = query(
        Path::new("."),
        &json!({"op":"search","root":"root","query":"@6","projectFiles":false}),
        &records,
        &[],
    )?;
    let current = &hits["hits"][0];
    assert_eq!(current["readRequest"]["revision"], 3);
    assert_eq!(current["targetInput"]["readRequest"], input["readRequest"]);
    let snapshot = query(
        Path::new("."),
        &json!({"op":"snapshot","root":"root"}),
        &records,
        &[],
    )?;
    assert_eq!(snapshot["items"][4]["type"], "definition");
    assert_eq!(snapshot["notebooks"][0]["definitions"][0]["pinned"], true);
    Ok(())
}

#[test]
fn conditional_application_only_after_all_obligations_are_met() -> Result<()> {
    let mut records = example();
    let q = json!({"op":"context","root":"root","id":"@2"});
    assert!(query(Path::new("."), &q, &records, &[])?["focus"]["dischargeRequest"].is_null());
    records.push(json!({"id":"@8","root":"root","kind":"proof","status":"replayed","links":[{"id":"@1","rel":"proves","version":1}]}));
    records[1]["status"] = json!("replayed");
    records[1]["proofs"] = json!(["@8"]);
    let ready = query(Path::new("."), &q, &records, &[])?;
    assert_eq!(
        ready["focus"]["dischargeRequest"],
        json!({"op":"discharge","root":"root","id":"@2","revision":1,"with":["@8"]})
    );
    assert_eq!(ready["status"], "open");
    records[8]["stale"] = json!(true);
    assert!(query(Path::new("."), &q, &records, &[])?["focus"]["dischargeRequest"].is_null());
    Ok(())
}

#[test]
fn context_never_overruns_a_character_budget() -> Result<()> {
    let mut records = example();
    for r in &mut records {
        for k in ["title", "content", "formal", "scope"] {
            r[k] = json!("∀∃\n\t\u{1}💡".repeat(4000));
        }
    }
    for budget in [1024, 1500, 2191, 4096, 8192] {
        let q = json!({"op":"context","root":"root","budget":budget,"id":"@2","detail":true});
        let c = query(Path::new("."), &q, &records, &[])?;
        assert!(c.to_string().chars().count() <= budget);
        assert_eq!(c["truncated"], true);
    }
    let q = json!({"op":"context","root":"root","budget":1024,"area":"雪\t".repeat(1000)});
    let c = query(Path::new("."), &q, &records, &[])?;
    assert!(c.to_string().chars().count() <= 1024);
    assert_eq!(c["readRequest"]["id"], "root");
    Ok(())
}

#[test]
fn context_preserves_goal_and_focused_premises_through_unrelated_activity() -> Result<()> {
    let mut records = example();
    records[0]["links"] = json!([{"id":"@6","rel":"uses","revision":3,"version":1}]);
    records[0]["modules"] = json!(["Std"]);
    let mut events = vec![];
    for n in 10..160 {
        let id = format!("@{n}");
        events.push(json!({"seq":n,"id":id,"status":"saved","revision":1}));
        records.push(json!({"id":id,"root":"root","title":format!("Experiment {n}"),"kind":"experiment",
            "status":"finished", "agent":"worker","revision":1,"result":{"output":"No candidates".repeat(70)}}));
    }
    let q = json!({"root":"root","op":"context","id":"@2","budget":2400});
    let response = query(Path::new("."), &q, &records, &events[events.len() - 40..])?;
    assert_eq!(response["target"], records[0]["formal"]);
    assert_eq!(response["targetInputs"][0]["version"], 1);
    assert_eq!(response["modules"][0], "Std");
    assert_eq!(response["focus"]["links"][1]["title"], "Parity");
    assert_eq!(response["openStatements"][0]["id"], "@1");
    assert_eq!(response["cursor"], 159);
    assert_eq!(response["truncated"], true);
    assert!(response.to_string().chars().count() <= 2400);
    Ok(())
}

#[test]
fn a_busy_area_cannot_bury_the_handoff_or_verification_warnings() -> Result<()> {
    let mut rows = example();
    rows.push(
        json!({"id":"@8","kind":"handoff","area":"Parity","revision":1,
        "title":"Find the even factor","content":"Check the parity obligation.",
        "links":[{"id":"@1","rel":"related","revision":1,"version":1}]}),
    );
    rows.push(
        json!({"id":"@9","kind":"experiment","area":"Parity","status":"stale",
        "legacy_result":{"output":"Do not present this old run."}}),
    );
    for id in 10..130 {
        rows.push(
            json!({"id":format!("@{id}"),"kind":"experiment","status":"finished",
            "area":"Sampling","revision":1,"title":"Another sample",
            "result":{"output":"Finite evidence.".repeat(25)}}),
        );
    }
    let view = query(
        Path::new("."),
        &json!({"op":"context","root":"root"}),
        &rows,
        &[],
    )?;
    assert!(view.to_string().chars().count() <= 4096);
    assert_eq!(view["target"], rows[0]["formal"]);
    assert_eq!(view["handoffs"][0]["id"], "@8");
    assert_eq!(
        view["handoffs"][0]["links"][0]["readRequest"]["revision"],
        2
    );
    assert_eq!(view["needsAttention"][0]["id"], "@9");
    assert!(view["needsAttention"][0]["output"].is_null());
    assert_eq!(view["openStatements"][0]["id"], "@1");
    assert_eq!(view["negativeFindings"][0]["id"], "@3");
    assert_eq!(view["reviews"][0]["evidence"], "opinion");
    assert_eq!(view["truncated"], true);
    Ok(())
}

#[test]
fn browse_and_read_requests_use_primitive_kinds_and_keep_the_filter() -> Result<()> {
    let records = example();
    let c = query(
        Path::new("."),
        &json!({"op":"context","root":"root","id":"@6","kind":"document"}),
        &records,
        &[],
    )?;
    assert_eq!(
        c["readRequest"],
        json!({"op":"read","root":"root","id":"@6","revision":3})
    );
    assert_eq!(c["focus"]["kind"], "document");
    assert_eq!(c["focus"]["role"], "definition");
    let docs = query(Path::new("."), &c["browseRequest"], &records, &[])?;
    assert_eq!(docs["total"], 4);
    assert!(
        array(&docs, "hits")
            .iter()
            .all(|r| r["kind"] == "document" && r["readRequest"]["id"] == r["id"])
    );
    for (kind, total) in [("program", 1), ("statement", 2), ("proof", 1)] {
        let hits = query(
            Path::new("."),
            &json!({"op":"search","root":"root","kind":kind}),
            &records,
            &[],
        )?;
        assert_eq!(hits["total"], total);
        assert!(array(&hits, "hits").iter().all(|r| r["kind"] == kind));
    }
    Ok(())
}

#[test]
fn only_fresh_replays_offer_an_export() -> Result<()> {
    let mut records = example();
    records[0]["proofs"] = json!(["@8"]);
    records[0]["status"] = json!("replayed");
    records.push(
        json!({"id":"@8","root":"root","revision":2,"kind":"proof","status":"replayed",
        "links":[{"id":"root","rel":"proves","version":1}]}),
    );
    let q = json!({"op":"context","root":"root"});
    let pending = query(Path::new("."), &q, &records, &[])?;
    assert_eq!(
        pending["solutions"][0]["nextRequest"],
        json!({"root":"root","op":"check","id":"@8","revision":2,"certify":true})
    );
    records[8]["check"] = json!({"verification":{"freshReplay":true,"root":true}});
    let ready = query(Path::new("."), &q, &records, &[])?;
    assert_eq!(
        ready["solutions"][0]["nextRequest"],
        json!({"root":"root","op":"export","id":"@8","revision":2})
    );
    records[0]["status"] = json!("conflict");
    let conflict = query(Path::new("."), &q, &records, &[])?;
    assert!(conflict["solutions"].is_null());
    Ok(())
}

#[test]
fn graph_versions_and_desktop_preserve_metadata_edits() -> Result<()> {
    let mut records = example();
    let q = json!({"op":"snapshot","root":"root"});
    let snapshot = query(Path::new("."), &q, &records, &[])?;
    assert_eq!(snapshot["format"], "propolis/2");
    assert_eq!(snapshot["notebooks"][0]["draft"], records[2]["content"]);
    assert_eq!(snapshot["notebooks"][0]["proofs"][0]["rel"], "attempted_by");
    assert_ne!(snapshot["notebooks"][0]["proofs"][0]["stale"], true);
    assert_eq!(snapshot["items"][0]["from"][0]["id"], "@1");
    assert_eq!(snapshot["items"][0]["conclusion"]["id"], "root");
    assert_eq!(snapshot["items"][0]["conclusion"]["rel"], "proves");
    assert_ne!(snapshot["items"][0]["from"][0]["stale"], true);
    assert_eq!(snapshot["items"][3]["archived"], true);
    assert_eq!(snapshot["items"][4]["from"][0]["changed"], true);
    assert_ne!(snapshot["items"][4]["from"][0]["stale"], true);
    assert!(snapshot["items"][4]["check"]["source"].is_null());
    records[1]["version"] = json!(2);
    records[2]["stale"] = json!(true);
    let snapshot = query(Path::new("."), &q, &records, &[])?;
    assert_eq!(snapshot["items"][0]["from"][0]["stale"], true);
    assert_eq!(snapshot["notebooks"][0]["draft"], "");
    Ok(())
}

#[test]
fn search_prioritizes_current_declarations_and_excludes_hidden_sources() -> Result<()> {
    let dir = tempdir()?;
    fs::write(
        dir.path().join("Lib.lean"),
        "namespace Arithmetic\n-- 𝟘İ\ntheorem consecutive_even : True := trivial",
    )?;
    for d in [
        ".lake",
        "target",
        "build",
        "node_modules",
        "dist",
        ".private",
    ] {
        fs::create_dir(dir.path().join(d))?;
        fs::write(dir.path().join(d).join("Test.lean"), "consecutive_even")?;
    }
    let records = example();
    let q = json!({"op":"search","root":"root","query":"consecutive even","limit":1});
    let first = query(dir.path(), &q, &records, &[])?;
    assert_eq!(first["total"], 2);
    assert_eq!(first["hits"][0]["pin"], json!({"id":"@6","revision":3}));
    let second = query(dir.path(), &first["pageRequest"], &records, &[])?;
    assert_eq!(second["hits"][0]["id"], "Lib.lean");
    assert_eq!(second["hits"][0]["line"], 3);
    assert_eq!(second["hits"][0]["leadOnly"], true);
    let old = query(
        dir.path(),
        &json!({"op":"search","root":"root","query":"thirty cases"}),
        &records,
        &[],
    )?;
    assert_eq!(old["hits"][0]["archived"], true);
    assert_eq!(old["hits"][0]["field"], "output");
    Ok(())
}

#[test]
fn source_search_ranks_names_and_signatures_ahead_of_mentions() -> Result<()> {
    let dir = tempdir()?;
    fs::create_dir(dir.path().join("Local"))?;
    fs::write(
        dir.path().join("A.lean"),
        "-- Nat.add_comm\n#check Nat.add_comm",
    )?;
    fs::write(
        dir.path().join("Local/Arithmetic.lean"),
        concat!(
            "namespace Nat\n/- note /- nested -/\ntheorem add_comm : False := by sorry\n-/\n",
            "section\n@[simp] protected theorem add_comm (a b : ℕ) :\n  a + b = b + a := by skip\n",
            "end\nlemma add_comm_aux : True := trivial\nend Nat\n",
            "def twice : ℕ → ℕ := fun n => n+n\n"
        ),
    )?;
    let find = |q: &str| {
        query(
            dir.path(),
            &json!({"op":"search","query":q,"limit":1}),
            &[],
            &[],
        )
    };
    let first = find("Nat.add_comm")?;
    let best = &first["hits"][0];
    assert_eq!(best["path"], "Local/Arithmetic.lean");
    assert_eq!(best["name"], "Nat.add_comm");
    assert_eq!(best["line"], 6);
    assert_eq!(best["leadOnly"], true);
    assert!(best["pin"].is_null() && best["readRequest"].is_null());
    assert!(text(best, "snippet").contains("a + b = b + a"));
    assert_eq!(first["total"], 3);
    let second = query(dir.path(), &first["pageRequest"], &[], &[])?;
    assert_eq!(second["hits"][0]["name"], "Nat.add_comm_aux");
    let third = query(dir.path(), &second["pageRequest"], &[], &[])?;
    assert_eq!(third["hits"][0]["path"], "A.lean");
    assert!(third["hits"][0]["name"].is_null());
    let signature = find("Nat -> Nat")?;
    assert_eq!(signature["hits"][0]["name"], "twice");
    assert_eq!(signature["hits"][0]["line"], 11);
    assert_eq!(find("nat -> nat")?["hits"][0]["name"], "twice");
    Ok(())
}

#[test]
fn file_browsing_skips_generated_and_unreadable_sources() -> Result<()> {
    let dir = tempdir()?;
    fs::create_dir(dir.path().join("Build"))?;
    fs::write(
        dir.path().join("Build/Generated.lean"),
        "axiom hidden : False",
    )?;
    fs::write(dir.path().join("Invalid.lean"), [0xff, 0xfe])?;
    fs::write(dir.path().join("Valid.lean"), "def x := 1")?;
    let out = query(dir.path(), &json!({"op":"search","kind":"file"}), &[], &[])?;
    assert_eq!(out["skippedPaths"], 1);
    assert_eq!(out["total"], 1);
    assert_eq!(out["hits"][0]["path"], "Valid.lean");
    Ok(())
}

#[test]
fn cross_investigation_library_and_stale_search_never_issue_pins() -> Result<()> {
    let mut records = example();
    let mut other = records[6].clone();
    other["root"] = json!("another");
    records.push(other);
    let hits = query(
        Path::new("."),
        &json!({"op":"library","query":"Arithmetic.consecutive_even"}),
        &records,
        &[],
    )?;
    assert_eq!(hits["total"], 2);
    assert_ne!(hits["hits"][0]["root"], hits["hits"][1]["root"]);
    for hit in array(&hits, "hits") {
        assert_eq!(hit["leadOnly"], true);
        assert!(hit["pin"].is_null());
    }
    records.pop();
    records[6]["stale"] = json!(true);
    let hits = query(
        Path::new("."),
        &json!({"op":"search","root":"root","query":"consecutive","projectFiles":false}),
        &records,
        &[],
    )?;
    assert_eq!(hits["total"], 1);
    assert!(hits["hits"][0]["pin"].is_null());
    Ok(())
}
