use super::*;
use std::{fs, path::Path};
use tempfile::tempdir;

fn fixtures(values: &[Value]) -> Result<Vec<ViewRecord>> {
    let root = values
        .iter()
        .find(|r| r["kind"] == "problem")
        .map_or("root", |r| text(r, "id"));
    values
        .iter()
        .map(|data| {
            let kind = Kind::parse(text(data, "kind"))?;
            let status = &data["status"];
            let state = if data["stale"] == true || status == "stale" {
                State::Stale
            } else if status == "conflict" {
                State::Conflict
            } else if status == "pending" {
                State::Active(crate::store::Phase::Queued)
            } else if status == "open" {
                State::Open
            } else if let Ok(verdict) = serde_json::from_value(status.clone()) {
                State::Verdict(verdict)
            } else if let Ok(outcome) = serde_json::from_value(status.clone()) {
                State::Completed(outcome)
            } else if let Ok(phase) = serde_json::from_value(status.clone()) {
                State::Active(phase)
            } else {
                State::initial(kind)
            };

            let mut data = data.clone();
            let fields = data.as_object_mut().unwrap();
            fields.entry("root").or_insert(json!(root));
            fields.entry("revision").or_insert(json!(1));
            fields.entry("version").or_insert(json!(1));
            if let Some(pins) = data.get_mut("links").and_then(Value::as_array_mut) {
                for pin in pins {
                    let pin = pin.as_object_mut().unwrap();
                    pin.entry("revision").or_insert(json!(1));
                    pin.entry("version").or_insert(json!(1));
                }
            }
            if let Some(result) = data.get_mut("result").and_then(Value::as_object_mut) {
                result.entry("status").or_insert(json!("finished"));
            }
            let record: crate::Record = serde_json::from_value(data.clone())?;
            let mut facts: crate::model::Facts = serde_json::from_value(data.clone())?;
            facts.state = state;
            if let Some(id) = data["job"]["id"].as_str()
                && let Ok(phase) =
                    serde_json::from_value::<crate::store::Phase>(data["job"]["status"].clone())
            {
                facts.job = Some(serde_json::from_value(json!({
                    "id":id,"status":phase,"root":record.root,"subject":record.id,
                    "version":1,"revision":1,"lane":if kind==Kind::Program{"program"}else{"lean"}
                }))?);
            }
            Ok(ViewRecord { record, facts })
        })
        .collect()
}
fn query(project: &Path, q: &Value, records: &[Value], events: &[Value]) -> Result<Value> {
    let records = fixtures(records)?;
    let request: Query = serde_json::from_value(q.clone())?;
    if matches!(request.op, Op::Search | Op::Library) {
        let mut search = Search::new(&request)?;
        search.scan(records, None, |_| Ok(None))?;
        return Ok(search.finish(project));
    }
    let events = events
        .iter()
        .map(|e| {
            let mut data = json!({"root":request.root,"revision":1,"kind":"note","status":"saved"});
            data.as_object_mut()
                .unwrap()
                .extend(e.as_object().unwrap().clone());
            serde_json::from_value(data)
        })
        .collect::<serde_json::Result<Vec<_>>>()?;
    super::query(&request, &records, &events)
}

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
        json!({"id":"@5","kind":"experiment","status":"saved","language":"python","revision":2,"version":2,"result":{"output":"Tested thirty cases\nSquare checks passed."}}),
        json!({"id":"@6","kind":"definition","status":"checked","version":1,"revision":3,
            "title":"Fact","content":"theorem consecutive_even : True := trivial",
            "check":{"exports":[{"name":"Arithmetic.consecutive_even","line":1}],"source":"Exclude this source"},
            "links":[{"id":"@5","rel":"inspired_by","revision":1,"version":1}]}),
        json!({"id":"@7","kind":"argument","status":"saved","content":"Use modular arithmetic","links":[{"id":"root","rel":"proves","revision":1,"version":1}]}),
    ].into_iter().map(|mut r| {r["root"]=json!("root");r}).collect()
}

#[test]
fn search_prioritizes_exact_targets_and_exposes_assumptions() -> Result<()> {
    let dir = tempdir()?;
    let mut rows = example();
    rows[3]["title"] = rows[1]["formal"].clone();
    let exact = query(
        dir.path(),
        &json!({"op":"search","root":"root","query":rows[1]["formal"]}),
        &rows,
        &[],
    )?;
    assert_eq!(exact["hits"][0]["id"], "@1");
    assert_eq!(exact["hits"][0]["formal"], rows[1]["formal"]);
    let proof = query(
        dir.path(),
        &json!({"op":"search","root":"root","query":"@2"}),
        &rows,
        &[],
    )?;
    let hit = &proof["hits"][0];
    for link in rows[2]["links"].as_array_mut().unwrap() {
        link["root"] = json!("root");
    }
    assert_eq!(hit["links"], rows[2]["links"]);
    assert_eq!(hit["status"], "conditional");
    assert!(hit.get("pin").is_none());
    Ok(())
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
fn focused_context_follows_each_pin_and_filters_unrelated_work() -> Result<()> {
    let records = example();
    let events = [
        json!({"seq":22,"id":"@2","status":"submitted"}),
        json!({"seq":28,"id":"@5","status":"saved"}),
    ];
    let q = json!({"op":"context","root":"root","id":"@1","since":21});
    let c = query(Path::new("."), &q, &records, &events)?;
    assert_eq!(c["status"], "open");
    assert_eq!(c["focus"]["formal"], records[1]["formal"]);
    assert_eq!(c["impact"]["downstream"], 1);
    assert_eq!(c["dependents"][0]["rel"], "requires");
    assert_eq!(c["alternatives"][0]["links"][1]["status"], "open");
    assert!(c["experiments"].is_null() && c["notes"].is_null());
    assert_eq!(c["nextRequest"]["since"], 28);
    assert_eq!(array(&c, "changes").len(), 1);
    assert_eq!(c["changes"][0]["id"], "@2");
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
fn only_explicit_counterexamples_are_flagged_and_warnings_remain_visible() -> Result<()> {
    let mut records = example();
    records.push(
        json!({"id":"@8","kind":"experiment","tag":"counterexample","scope":"n ≤ 7",
        "status":"finished","revision":1,"witness":{"n":3},"result":{"output":"False"},
        "links":[{"id":"@1","rel":"input","revision":2,"version":1}]}),
    );
    records.push(
        json!({"id":"@9","kind":"note","tag":"dead_end","status":"saved",
        "links":[{"id":"@1","rel":"related"}]}),
    );
    records.push(
        json!({"id":"@10","kind":"experiment","tag":"counterexample","status":"stale",
        "result":{"output":"stale output"}}),
    );
    records.push(json!({"id":"@11","kind":"experiment","tag":"counterexample","status":"running"}));
    let response = query(
        Path::new("."),
        &json!({"op":"context","root":"root","budget":8192}),
        &records,
        &[],
    )?;
    assert_eq!(array(&response, "negativeFindings").len(), 1);
    let witness = &response["negativeFindings"][0];
    assert_eq!(witness["kind"], "program");
    assert_eq!(witness["evidence"], "experimental");
    assert_eq!(witness["scope"], "n ≤ 7");
    assert_eq!(witness["witness"]["n"], 3);
    assert_eq!(response["status"], "open");
    assert_eq!(response["active"][0]["id"], "@11");
    assert_eq!(response["needsAttention"][0]["id"], "@10");
    assert!(response["needsAttention"][0]["output"].is_null());
    assert_eq!(response["experiments"][0]["evidence"], "experimental");
    let focus = query(
        Path::new("."),
        &json!({"op":"context","root":"root","id":"@1"}),
        &records,
        &[],
    )?;
    assert_eq!(focus["negativeFindings"][0]["id"], "@8");
    assert_eq!(focus["impact"]["direct"], 2);

    // The focused proof uses @1. A different claim version or a secondary
    // data input is insufficient to attach a test to this assumption.
    let q = json!({"op":"context","root":"root","id":"@2"});
    let proof = query(Path::new("."), &q, &records, &[])?;
    assert_eq!(proof["negativeFindings"][0]["id"], "@8");
    records[8]["tag"] = json!("boundary");
    let proof = query(Path::new("."), &q, &records, &[])?;
    assert!(proof["negativeFindings"].is_null());
    assert!(array(&proof, "experiments").iter().any(|r| r["id"] == "@8"));
    records[8]["tag"] = json!("counterexample");
    records[8]["links"][0]["version"] = json!(2);
    assert!(query(Path::new("."), &q, &records, &[])?["negativeFindings"].is_null());
    records[8]["links"] =
        json!([{"rel":"input","id":"@3","version":1},{"rel":"input","id":"@1","version":1}]);
    assert!(query(Path::new("."), &q, &records, &[])?["negativeFindings"].is_null());
    Ok(())
}

#[test]
fn downstream_pages_cover_the_graph_and_guard_only_affected_rows() -> Result<()> {
    let mut rows = vec![
        json!({"id":"r","kind":"problem","revision":1,"status":"open"}),
        json!({"id":"a","kind":"note","revision":1,"links":[{"id":"b","rel":"uses"}]}),
    ];
    for n in 0..1000 {
        rows.push(
            json!({"id":format!("@{n}"),"revision":1,"kind":"note","status":"stale",
        "links":[{"id":"a","revision":1,"rel":"uses"}]}),
        );
    }
    rows.push(json!({"id":"b","kind":"note","revision":1,"links":[{"id":"@1","rel":"uses"},{"id":"@2","rel":"uses"}]}));
    let fetch = |q: &Value, rows: &[Value]| query(Path::new("."), q, rows, &[]);
    let first = fetch(
        &json!({"op":"context","root":"r","id":"a","budget":1024}),
        &rows,
    )?;
    assert_eq!(first["impact"]["direct"], 1000);
    assert_eq!(first["impact"]["downstream"], 1001);
    let mut page = first.clone();
    let mut ids = HashSet::new();
    loop {
        assert!(page.to_string().chars().count() <= 1024);
        for entry in array(&page, "dependents") {
            assert!(ids.insert(entry["id"].clone()));
            assert_eq!(entry["readRequest"]["revision"], 1);
        }
        if page["pageRequest"].is_null() {
            break;
        }
        assert_eq!(page["pageRequest"]["offset"], ids.len());
        page = fetch(&page["pageRequest"], &rows)?;
    }
    assert_eq!(ids.len(), 1001);
    assert!(ids.contains(&json!("b")));
    let next = &first["pageRequest"];
    rows.push(json!({"id":"unrelated","revision":1,"kind":"note"}));
    assert_eq!(fetch(next, &rows)?["total"], 1001);
    rows[2]["revision"] = json!(2);
    let changed = fetch(next, &rows)?;
    assert_eq!(changed["status"], "changed");
    assert_eq!(fetch(&changed["restartRequest"], &rows)?["offset"], 0);
    Ok(())
}

#[test]
fn dependency_impact_counts_each_consumer_once_and_excludes_frozen_inputs() -> Result<()> {
    let rows = [
        json!({"id":"r","kind":"problem","formal":"True","links":[{"id":"@1","rel":"uses"}]}),
        json!({"id":"@1","kind":"definition","status":"checked"}),
        json!({"id":"@2","kind":"proof","status":"replayed","links":[{"id":"@1","rel":"uses"}]}),
        json!({"id":"@3","kind":"proof","status":"conditional","links":[{"id":"@1","rel":"uses"}]}),
        json!({"id":"@4","kind":"proof","status":"repair","links":[{"id":"@2","rel":"uses"},{"id":"@3","rel":"uses"}]}),
        json!({"id":"@5","kind":"note","links":[{"id":"@1","rel":"related"}]}),
    ];
    let c = query(
        Path::new("."),
        &json!({"op":"context","root":"r","id":"@1"}),
        &rows,
        &[],
    )?;
    assert_eq!(
        c["impact"],
        json!({"direct":2,"downstream":3,"unresolved":2})
    );
    assert_eq!(array(&c, "dependents").len(), 2);
    assert!(!c.to_string().contains("@4"));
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
    assert_eq!(snapshot["records"][6]["kind"], "definition");
    assert_eq!(snapshot["records"][0]["links"][0]["pinned"], true);
    Ok(())
}

#[test]
fn review_exposes_only_exact_inputs_without_prior_verdicts() -> Result<()> {
    let mut records = example();
    records[0]["status"] = json!("replayed");
    records[0]["proofs"] = json!(["@2"]);
    records[2]["agent"] = json!("author");
    records[2]["links"][0]["revision"] = json!(2);
    records[2]["links"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"@4","rel":"related"}));
    records[2]["check"] = json!({"verification":{"theorem":"bias"},"errors":["opinion"]});
    records[1]["content"] = json!("newer note");
    let q = json!({"op":"context","root":"root","review":true,"id":"@2"});
    let c = query(Path::new("."), &q, &records, &[json!({"id":"@4","seq":10})])?;
    assert_eq!(c["review"], true);
    assert_eq!(c["focus"]["content"], records[2]["content"]);
    assert_eq!(c["focus"]["links"][1]["readRequest"]["revision"], 1);
    assert_eq!(c["target"], records[0]["formal"]);
    assert_eq!(array(&c["focus"], "links").len(), 2);
    for excluded in [
        "@4",
        "author",
        "replayed",
        "conditional",
        "newer note",
        "bias",
        "opinion",
        "status",
        "changes",
        "solutions",
    ] {
        assert!(!c.to_string().contains(excluded), "{excluded} in {c}");
    }
    records[2]["links"][1]["revision"] = json!(2);
    let c = query(Path::new("."), &q, &records, &[])?;
    assert_eq!(c["inputs"][0]["formal"], records[1]["formal"]);
    assert_eq!(c["inputs"][0]["content"], records[1]["content"]);

    records[0]["revision"] = json!(3);
    records[0]["version"] = json!(3);
    records[0]["formal"] = json!("New proposition");
    let c = query(Path::new("."), &q, &records, &[])?;
    assert!(c["target"].is_null());
    assert!(!c.to_string().contains("New proposition"));
    assert_eq!(c["objectiveRequest"]["revision"], 2);
    assert_eq!(c["truncated"], true);
    for invalid in [
        json!({"op":"context","root":"root","review":true}),
        json!({"op":"context","root":"root","review":true,"id":"  "}),
    ] {
        assert!(query(Path::new("."), &invalid, &records, &[]).is_err());
    }
    Ok(())
}

#[test]
fn a_long_or_previewed_assumption_is_not_silently_shortened() -> Result<()> {
    let mut records = example();
    let q = json!({"op":"context","root":"root","id":"@1","budget":1024});
    records[1]["formal"] = json!("∀ n, ".repeat(600));
    let c = query(Path::new("."), &q, &records, &[])?;
    assert_eq!(c["truncated"], true);
    assert!(c["focus"]["formal"].is_null());
    assert_eq!(c["readRequest"]["id"], "@1");
    assert_eq!(c["readRequest"]["revision"], 2);
    records[1]["preview"] = json!(true);
    records[1]["formal"] = json!("partial assumption");
    let c = query(
        Path::new("."),
        &json!({"op":"context","root":"root","id":"@2"}),
        &records,
        &[],
    )?;
    assert_eq!(c["truncated"], true);
    assert!(c["openStatements"][0]["formal"].is_null());
    assert_eq!(c["openStatements"][0]["readRequest"]["revision"], 2);
    Ok(())
}

#[test]
fn independent_review_cannot_detach_a_result_from_its_scope() -> Result<()> {
    let mut rows = example();
    rows[5]["scope"] = json!("x ≤ 42 and ".repeat(700));
    rows[5]["witness"] = json!({"x":9});
    rows[5]["job"] = json!({"id":"completed-job","status":"finished"});
    rows[5]["result"] =
        json!({"status":"finished","output":"example output","warning":"previous judgment"});
    rows[3]["links"] = json!([{"rel":"input","id":"@5","revision":2,"version":2}]);
    let q = json!({"op":"context","root":"root","review":true,"id":"@3"});
    let c = query(Path::new("."), &q, &rows, &[])?;
    assert_eq!(c["focus"]["links"][0]["readRequest"]["revision"], 2);
    assert_eq!(c["inputs"][0]["truncated"], true);
    assert!(c["inputs"][0]["witness"].is_null());
    assert!(c["inputs"][0]["output"].is_null());

    rows[5]["scope"] = json!("x = 9");
    rows[5]["witness"] = json!("9".repeat(4090));
    let c = query(Path::new("."), &q, &rows, &[])?;
    assert_eq!(c["inputs"][0]["truncated"], true);
    assert!(c["inputs"][0]["output"].is_null());

    rows[5]["witness"] = json!({"x":9});
    let c = query(Path::new("."), &q, &rows, &[])?;
    assert_eq!(c["inputs"][0]["scope"], "x = 9");
    assert_eq!(c["inputs"][0]["witness"]["x"], 9);
    assert_eq!(c["inputs"][0]["output"], "example output");
    assert!(!c.to_string().contains("previous judgment"));
    rows[5]["result"]["status"] = json!("interrupted");
    let partial = query(Path::new("."), &q, &rows, &[])?;
    assert!(partial["inputs"][0]["output"].is_null());
    Ok(())
}

#[test]
fn a_long_goal_and_an_exact_focus_can_share_a_small_response() -> Result<()> {
    let mut rows = example();
    rows[0]["formal"] = json!("True ∧ ".repeat(63) + "True");
    for review in [false, true] {
        let q = json!({"op":"context","root":"root","id":"@1","budget":1024,"review":review});
        let c = query(Path::new("."), &q, &rows, &[])?;
        assert_eq!(c["target"], rows[0]["formal"]);
        assert_eq!(c["focus"]["id"], "@1");
        assert_eq!(c["focus"]["revision"], 2);
        assert_eq!(c["readRequest"]["revision"], 2);
        assert!(c.to_string().chars().count() <= 1024);
    }
    Ok(())
}

#[test]
fn repair_diagnostics_are_local_and_not_independent_review_material() -> Result<()> {
    let mut rows = example();
    rows[2]["status"] = json!("repair");
    rows[2]["job"] = json!({"id":"failed-job","status":"finished"});
    rows[2]["check"] = json!({
        "goals":[{"text":"⊢ False"}],"errors":["type mismatch","regression"],
        "delta":{"previousJob":"prior","addedGoals":1},"source":"do not inline"
    });
    let mut q = json!({"op":"context","root":"root","id":"@2"});
    let c = query(Path::new("."), &q, &rows, &[])?;
    let attempt = &c["focus"];
    assert_eq!(attempt["job"]["id"], "failed-job");
    assert_eq!(attempt["goals"][0]["text"], "⊢ False");
    assert_eq!(attempt["errors"][0], "type mismatch");
    assert_eq!(attempt["delta"]["addedGoals"], 1);
    assert_eq!(attempt["truncated"], true);
    assert!(!c.to_string().contains("do not inline"));
    q["review"] = json!(true);
    let review = query(Path::new("."), &q, &rows, &[])?;
    for k in ["status", "errors", "goals", "delta", "job"] {
        assert!(review["focus"].get(k).is_none());
    }
    Ok(())
}

#[test]
fn retesting_a_witness_requires_one_changed_claim_and_no_other_stale_inputs() -> Result<()> {
    let mut rows = example();
    rows[1]["version"] = json!(2);
    rows.push(
        json!({"id":"@8","revision":4,"kind":"experiment","scope":"n = 3",
        "tag":"counterexample","witness":{"n":3},"status":"stale","links":[
        {"rel":"input","id":"@1","version":1,"revision":1},
        {"rel":"input","id":"@3","version":1,"revision":1}]}),
    );
    let q = json!({"op":"context","root":"root","id":"@1"});
    let c = query(Path::new("."), &q, &rows, &[])?;
    let warning = &c["needsAttention"][0];
    assert_eq!(warning["id"], "@8");
    assert_eq!(
        warning["retestRequest"],
        json!({"op":"run","root":"root","id":"@8","revision":4,"against":2})
    );
    assert!(c["negativeFindings"].is_null());
    rows[3]["version"] = json!(2);
    let c = query(Path::new("."), &q, &rows, &[])?;
    assert!(c["needsAttention"][0]["retestRequest"].is_null());

    // Restoring a statement's original prose removes the claim to test.
    rows[3]["version"] = json!(1);
    rows[1] =
        json!({"id":"@1","kind":"document","revision":3,"version":3,"content":"Original prose"});
    let c = query(Path::new("."), &q, &rows, &[])?;
    assert_eq!(c["needsAttention"][0]["id"], "@8");
    assert!(c["needsAttention"][0]["retestRequest"].is_null());
    Ok(())
}

#[test]
fn context_never_overruns_a_character_budget() -> Result<()> {
    let mut records = example();
    for r in &mut records {
        for k in ["title", "content", "formal", "scope"] {
            if k != "formal" || r.get(k).is_some() {
                r[k] = json!("∀∃\n\t\u{1}💡".repeat(4000));
            }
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
    assert!(response["experiments"].is_null());
    assert_eq!(response["focus"]["links"][1]["readRequest"]["revision"], 1);
    assert!(response.to_string().chars().count() <= 2400);
    Ok(())
}

#[test]
fn a_busy_area_cannot_bury_counterexamples_or_verification_warnings() -> Result<()> {
    let mut rows = example();
    rows.push(
        json!({"id":"@8","kind":"experiment","scope":"odd m","status":"finished","tag":"counterexample",
        "area":"Parity","revision":1,"title":"Parity fails","result":{"output":"odd m = 1 fails"},
        "links":[{"id":"@1","rel":"input","revision":1,"version":1}]}),
    );
    rows.push(
        json!({"id":"@9","kind":"experiment","area":"Parity","status":"stale",
        "result":{"output":"Do not present this old run."}}),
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
    assert_eq!(view["negativeFindings"][0]["id"], "@8");
    assert_eq!(
        view["negativeFindings"][0]["links"][0]["readRequest"]["revision"],
        1
    );
    assert_eq!(view["needsAttention"][0]["id"], "@9");
    assert!(view["needsAttention"][0]["output"].is_null());
    assert_eq!(view["openStatements"][0]["id"], "@1");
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
    assert_eq!(c["focus"]["kind"], "definition");
    let docs = query(Path::new("."), &c["browseRequest"], &records, &[])?;
    assert_eq!(docs["total"], 3);
    assert!(
        array(&docs, "hits")
            .iter()
            .all(|r| r["kind"] == "document" && r["readRequest"]["id"] == r["id"])
    );
    for (kind, total) in [
        ("program", 1),
        ("statement", 2),
        ("proof", 1),
        ("definition", 1),
    ] {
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
    assert!(pending["solutions"].is_null());
    records[8]["certified"] = json!(true);
    records[8]["signatureTruncated"] = json!(true);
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
    assert_eq!(snapshot["format"], "propolis/4");
    let rows = &snapshot["records"];
    assert_eq!(rows[1]["dependents"], 1);
    assert!(rows[2]["content"].is_null());
    assert_eq!(rows[2]["links"][0]["id"], "root");
    assert_eq!(rows[2]["links"][0]["rel"], "proves");
    assert_ne!(rows[2]["links"][0]["stale"], true);
    assert_eq!(rows[2]["links"][1]["id"], "@1");
    assert_ne!(rows[2]["links"][1]["stale"], true);
    assert_eq!(rows[6]["links"][0]["changed"], true);
    assert_ne!(rows[6]["links"][0]["stale"], true);
    assert!(rows[6]["check"].is_null());
    records[1]["version"] = json!(2);
    records[2]["stale"] = json!(true);
    let snapshot = query(Path::new("."), &q, &records, &[])?;
    assert_eq!(snapshot["records"][2]["links"][1]["stale"], true);
    assert_eq!(snapshot["records"][2]["stale"], true);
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
    assert_eq!(
        first["hits"][0]["pin"],
        json!({"root":"root","id":"@6","revision":3})
    );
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

    // The path, line and name can all survive a changed proposition.
    let path = dir.path().join("Local/Arithmetic.lean");
    fs::write(&path, fs::read_to_string(&path)?.replace("b + a", "a + b"))?;
    let changed = query(dir.path(), &first["pageRequest"], &[], &[])?;
    assert_eq!(changed["status"], "changed");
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

#[test]
fn every_local_view_rejects_a_foreign_head_and_search_checks_expansion() -> Result<()> {
    let mut rows = example();
    for root in ["other", ""] {
        rows[2]["root"] = json!(root);
        for op in ["context", "graph", "snapshot", "search"] {
            let q = json!({"op":op,"root":"root","projectFiles":false});
            assert!(query(Path::new("."), &q, &rows, &[]).is_err(), "{op}");
        }
    }
    rows[2]["root"] = json!("root");
    rows[2]["preview"] = json!(true);
    let q = serde_json::from_value(json!({"op":"search","root":"root","query":"intro"}))?;
    let result = Search::new(&q)?.scan(fixtures(&rows)?, None, |row| {
        assert_eq!(row.id(), "@2");
        Ok(Some(crate::model::Detail {
            body: Kind::Definition.into(),
            content: String::new(),
            signature: None,
            result: None,
        }))
    });
    assert!(result.is_err(), "accepted a changed kind");
    Ok(())
}

#[test]
fn pending_jobs_have_one_classification_across_views() -> Result<()> {
    let rows = [
        json!({"root":"r","id":"r","kind":"problem","revision":1,"version":1,"title":"Question"}),
        json!({"root":"r","id":"@1","kind":"experiment","revision":1,"version":1,"status":"queued","job":{"id":"run","status":"queued"}}),
    ];
    let view = |op| {
        query(
            Path::new("."),
            &json!({"op":op,"root":"r","projectFiles":false}),
            &rows,
            &[],
        )
    };
    let snapshot = view("snapshot")?;
    let active = &view("context")?["active"][0];
    assert_eq!(snapshot["pending"], 1);
    assert_eq!(active["id"], "@1");
    assert_eq!(active["job"], snapshot["records"][1]["job"]);
    assert_eq!(view("graph")?["nodes"][1]["status"], active["status"]);
    let hit = &view("search")?["hits"][0];
    assert_eq!(hit["readRequest"], active["readRequest"]);
    assert!(hit.get("pin").is_none());
    Ok(())
}

#[test]
fn rendering_cannot_change_identity_dependencies_or_evidence() -> Result<()> {
    let mut rows = fixtures(&example())?;
    let q = serde_json::from_value(json!({"op":"snapshot","root":"root"}))?;
    // Opaque worker diagnostics cannot replace the selected identity or pins.
    rows[2].facts.check = Some(
        json!({"id":"elsewhere","kind":"statement","status":"replayed",
        "certified":true,"links":[]}),
    );
    rows[1].facts.trace = Some(json!({"version":99}));
    let index = Index::new(&q, &rows, None)?;
    let proof = index.by_id["@2"];
    assert_eq!(proof.card()["status"], "conditional");
    assert_eq!(proof.card()["id"], "@2");
    assert!(!proof.checked());
    assert_ne!(proof.facts.certified, Some(true));
    assert_eq!(proof.links().len(), 2);
    assert_eq!(index.direct_count(index.by_id["@1"]), 1);
    assert!(matches!(
        index.target(proof, &proof.links()[1]),
        Target::Current(_)
    ));
    Ok(())
}
