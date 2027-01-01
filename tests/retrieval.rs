//! Exercise search and program discovery through the agent-facing interface.
use anyhow::Result;
use propolis::{Workspace, experiment};
use serde_json::json;
use std::{fs, sync::atomic::AtomicBool};
use tempfile::tempdir;

#[test]
fn proof_discovery_follows_the_declared_type_and_exact_premises() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let root = w.handle(json!({"op":"open","objective":"Parity","formal":"1 = 2"}))?;
    let premise = w.handle(json!({"op":"write","formal":"∀ n : Nat, n = n -- identity"}))?;
    let proof = w.handle(json!({
        "op":"write","area":"Cases","name":"Parity.distinct","refutes":root["root"],
        "requires":[premise["id"]],"lean":"intro _\ndecide"
    }))?;
    let context = w.handle(json!({"area":"Cases"}))?;
    let browse = &context["proofsRequest"];
    assert_eq!(browse["kind"], "proof");
    assert_eq!(browse["area"], "Cases");
    let signature =
        "theorem Parity.distinct : (\n(\n∀ n : Nat, n = n -- identity\n) →\n¬ (\n1 = 2\n)\n)";
    assert_eq!(context["alternatives"][0]["signature"], signature);
    for term in ["", "Parity.distinct", "forall ℕ", "1 = 2"] {
        let mut query = browse.clone();
        query["query"] = json!(term);
        let result = w.handle(query)?;
        let hit = &result["hits"][0];
        assert_eq!(hit["id"], proof["id"], "{term}: {result}");
        assert_eq!(hit["signature"], signature);
        assert_eq!(hit["status"], "unchecked");
        assert!(hit["pin"].is_null());
    }
    let blind = w.handle(json!({"op":"context","review":true,"id":proof["id"]}))?;
    assert!(blind.get("proofsRequest").is_none());
    assert!(blind["focus"].get("signature").is_none());
    w.handle(json!({"op":"write","id":premise["id"],"revision":1,"formal":"False"}))?;
    let old = w.handle(browse.clone())?;
    assert_eq!(old["hits"][0]["status"], "stale");
    assert!(old["hits"][0].get("signature").is_none());
    assert!(old["hits"][0].get("pin").is_none());
    Ok(())
}

#[test]
fn an_edit_outside_the_area_invalidates_the_visible_proof_and_its_page() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    w.handle(json!({"op":"open","objective":"Check a premise"}))?;
    w.handle(json!({"op":"write","formal":"True"}))?;
    w.handle(json!({"op":"write","area":"Cases","content":"Prove the base case"}))?;
    let name = "a".repeat(1000); // Larger than the per-record context budget.
    w.handle(json!({"op":"write","area":"Cases","name":name,"proves":"@1","lean":"trivial"}))?;
    let first = w.handle(json!({"op":"search","area":"Cases","limit":1}))?;
    assert_eq!(first["hits"][0]["status"], "unchecked");
    w.handle(json!({"op":"write","id":"@1","revision":1,"formal":"False"}))?;
    let moved = w.handle(first["pageRequest"].clone())?;
    assert_eq!(moved["status"], "changed");
    let fresh = w.handle(moved["restartRequest"].clone())?;
    assert_eq!(fresh["hits"][0]["status"], "stale");
    let context = w.handle(json!({"area":"Cases"}))?;
    let proof = &context["needsAttention"][0];
    assert_eq!(proof["id"], fresh["hits"][0]["id"]);
    assert_eq!(proof["status"], "stale");
    assert_eq!(proof["truncated"], true);
    assert!(proof["name"].is_null());
    assert_eq!(w.handle(proof["readRequest"].clone())?["name"], name);
    Ok(())
}

#[test]
fn a_focused_context_keeps_global_counts_and_proof_discovery() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    w.handle(json!({"op":"open","objective":"Discovery"}))?;
    w.handle(json!({"op":"write","formal":"True"}))?;
    w.handle(json!({"op":"write","proves":"@1","lean":"trivial"}))?;
    w.handle(json!({"op":"write","content":"Unrelated observation."}))?;
    w.handle(json!({"op":"write","content":"Follow-up.","related":["@3"]}))?;
    let focus = w.handle(json!({"op":"context","id":"@3"}))?;
    assert_eq!(focus["total"], 5);
    assert_eq!(focus["notes"][0]["id"], "@4");
    assert!(focus["alternatives"].is_null());
    let proofs = w.handle(focus["proofsRequest"].clone())?;
    assert_eq!(proofs["hits"][0]["id"], "@2");
    Ok(())
}

#[test]
fn implicit_history_and_browse_pages_stay_bound_to_the_selected_root() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    let root = w.handle(json!({"op":"open","objective":"First"}))?["root"].clone();
    w.handle(json!({"op":"write","content":"Initial"}))?;
    w.handle(json!({"op":"write","content":"Second"}))?;
    w.handle(json!({"op":"write","id":"@1","revision":1,"content":"Revised"}))?;
    let history = w.handle(json!({"op":"history","id":"@1","limit":1}))?;
    let browse = w.handle(json!({"op":"search","limit":1}))?;
    assert_eq!(browse["total"], 3);
    assert_eq!(browse["hits"][0]["id"], "@1");
    w.handle(json!({"op":"open","objective":"Another investigation"}))?;
    let older = w.handle(history["pageRequest"].clone())?;
    assert_eq!(older["root"], root);
    assert_eq!(older["history"][0]["revision"], 1);
    let next = w.handle(browse["pageRequest"].clone())?;
    assert_eq!(next["hits"][0]["id"], "@2");
    let last = w.handle(next["pageRequest"].clone())?;
    assert_eq!(last["hits"][0]["id"], root);
    assert!(last["pageRequest"].is_null());
    Ok(())
}

#[test]
fn a_previewed_claim_never_becomes_a_partial_theorem_signature() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), false)?;
    let formal = "True ∧ ".repeat(100) + "False";
    w.handle(json!({"op":"open","objective":"Long claim"}))?;
    let claim = w.handle(json!({"op":"write","formal":formal}))?;
    let proof = w.handle(json!({"op":"write","proves":claim["id"],"lean":"skip"}))?;
    let found = w.handle(json!({"op":"search","kind":"proof"}))?;
    let hit = &found["hits"][0];
    assert_eq!(hit["name"], proof["name"]);
    assert!(hit.get("signature").is_none());
    assert_eq!(hit["signatureTruncated"], true);
    let exact = w.handle(hit["readRequest"].clone())?;
    assert_eq!(exact["proposition"], formal);
    let context = w.handle(json!({}))?;
    assert_eq!(
        context["alternatives"][0]["readRequest"],
        hit["readRequest"]
    );
    Ok(())
}

#[test]
fn long_proof_types_are_searchable_and_follow_the_original_claim_revisions() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), false)?;
    w.handle(json!({"op":"open","objective":"Type search"}))?;
    let premise = "True ∧ ".repeat(1200) + "(∀ x : Nat, x + 37 = 37 + x)";
    let claim = w.handle(json!({"op":"write","formal":premise}))?;
    let goal = w.handle(json!({"op":"write","formal":"4 = 5"}))?;
    let proof = w.handle(json!({
        "op":"write","title":"Long type","area":"Cases","refutes":goal["id"],
        "requires":[claim["id"]],"lean":"intro _\ndecide"
    }))?;
    let proposition = format!("(\n{premise}\n) →\n¬ (\n4 = 5\n)");
    let search = |op: &str, term: &str| {
        w.handle(json!({"op":op,"kind":"proof","area":"Cases","query":term}))
    };
    for op in ["search", "library"] {
        for term in ["37 + x", "4 = 5", "forall ℕ"] {
            let page = search(op, term)?;
            assert_eq!(page["total"], 1, "{page}");
            let hit = &page["hits"][0];
            assert_eq!(hit["id"], proof["id"]);
            assert_eq!(hit["field"], "signature");
            assert_eq!(hit["signatureTruncated"], true);
            assert!(hit["signature"].is_null() && hit["pin"].is_null());
            assert_eq!(hit["readRequest"]["detail"], true);
            assert_eq!(
                w.handle(hit["readRequest"].clone())?["proposition"],
                proposition
            );
        }
    }
    let read = search("search", "37 + x")?["hits"][0]["readRequest"].clone();
    w.handle(json!({"op":"write","id":claim["id"],"revision":1,"formal":"False"}))?;
    assert_eq!(search("search", "37 + x")?["total"], 0);
    assert_eq!(search("search", "False")?["total"], 0);
    let stale = w.handle(read.clone())?;
    assert_eq!(stale["status"], "stale");
    assert_eq!(stale["proposition"], proposition);
    assert!(stale["signature"].is_null() && stale["pin"].is_null());
    w.handle(json!({
        "op":"write","id":proof["id"],"revision":1,
        "requires":[{"id":claim["id"],"revision":2}]
    }))?;
    assert_eq!(search("search", "False")?["total"], 1);
    let old = w.handle(read)?;
    assert_eq!(old["status"], "historical");
    assert_eq!(old["name"], proof["name"]);
    assert_eq!(old["proposition"], proposition);
    Ok(())
}

#[test]
#[ignore = "requires the pinned Lean toolchain"]
fn a_teammate_can_use_a_checked_lemma_directly_from_the_proof_list() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), false)?;
    let root = w.handle(json!({"op":"open","objective":"Zero","formal":"0 = 0"}))?;
    let claim = w.handle(json!({"op":"write","formal":"∀ n : Nat, n = n"}))?;
    let proof = w.handle(json!({
        "op":"check","agent":"alpha","proves":claim["id"],"name":"Team.identity",
        "lean":"intro n\nrfl","waitMs":120000
    }))?;
    assert_eq!(proof["status"], "replayed", "{proof}");
    w.handle(json!({"op":"write","id":proof["id"],"revision":1,"title":"Identity"}))?;
    w.handle(json!({"op":"write","proves":claim["id"],"lean":"skip"}))?;
    let context = w.handle(json!({"id":proof["id"]}))?;
    let list = w.handle(context["proofsRequest"].clone())?;
    let hit = &list["hits"][0];
    assert_eq!(
        hit["pin"],
        json!({"root":root["root"],"id":proof["id"],"revision":2})
    );
    assert_eq!(hit["pin"], context["focus"]["pin"]);
    assert_eq!(
        hit["signature"],
        "theorem Team.identity : (∀ n : Nat, n = n)"
    );
    let applied = w.handle(json!({
        "op":"check","agent":"beta","proves":root["root"],"uses":[hit["pin"]],
        "lean":format!("exact {} 0",hit["name"].as_str().unwrap()),"waitMs":120000
    }))?;
    assert_eq!(applied["status"], "replayed", "{applied}");
    let leads = w.handle(json!({"op":"library","kind":"proof","query":"Team.identity"}))?;
    assert_eq!(leads["hits"][0]["leadOnly"], true);
    assert!(leads["hits"][0]["pin"].is_null());
    Ok(())
}

#[test]
fn area_navigation_groups_descendants_without_coalescing_mathematical_names() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    w.handle(json!({"op":"open","objective":"Families"}))?;
    for (i, area) in [
        "Graph theory",
        "Graph theory / Packing",
        "GRAPH   theory / Packing / Cycles",
        "graph Theory / packing",
        "Graph theory II",
        "Z/nZ",
        "Z",
        "Z / %_",
        "Z / xy",
    ]
    .iter()
    .enumerate()
    {
        w.handle(json!({"op":"write","area":area,"content":format!("Result {i}")}))?;
    }
    let root = w.handle(json!({}))?;
    assert_eq!(root["areaCount"], 4);
    let branch = root["areas"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["records"] == 4)
        .unwrap();
    let graph = w.handle(branch["contextRequest"].clone())?;
    assert_eq!(graph["areaCount"], 1);
    assert_eq!(graph["areas"][0]["records"], 3);
    let packing = w.handle(graph["areas"][0]["contextRequest"].clone())?;
    assert_eq!(packing["areas"][0]["records"], 1);
    let cycles = w.handle(packing["areas"][0]["contextRequest"].clone())?;
    assert!(cycles.get("areas").is_none());
    assert_eq!(cycles["notes"][0]["id"], "@3");
    for op in ["search", "library"] {
        for (label, count) in [
            (" Graph theory ", 4),
            ("GRAPH Theory  /  packing", 3),
            ("graph", 0),
            ("Z", 3),
            ("z/nz", 1),
            ("Z / %_", 1),
        ] {
            let hits = w.handle(json!({"op":op,"area":label,"projectFiles":false}))?;
            assert_eq!(hits["total"], count, "{op} {label}: {hits}");
        }
    }
    Ok(())
}

#[test]
fn blank_area_filters_match_unfiltered_context_and_file_search() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    w.handle(json!({"op":"open","objective":"Families"}))?;
    w.handle(json!({"op":"write","area":"Cycles","content":"A short note."}))?;
    fs::write(
        dir.path().join("Local.lean"),
        "theorem needle : True := trivial",
    )?;
    let context = w.handle(json!({}))?;
    for blank in ["", "  \t\n", "\u{2003}"] {
        assert_eq!(w.handle(json!({"area":blank}))?, context);
        for op in ["search", "library"] {
            let hits = w.handle(json!({"op":op,"kind":"file","area":blank,"query":"needle"}))?;
            assert_eq!(hits["hits"][0]["name"], "needle");
        }
    }
    Ok(())
}

#[test]
fn a_long_area_name_cannot_hide_shorter_siblings() -> Result<()> {
    let dir = tempdir()?;
    let w = Workspace::open(dir.path(), true)?;
    w.handle(json!({"op":"open","objective":"Families"}))?;
    w.handle(json!({"op":"write","area":"Cycles","content":"First note."}))?;
    w.handle(json!({"op":"write","area":"長".repeat(4096),"content":"Second note."}))?;
    let context = w.handle(json!({"budget":2048}))?;
    assert!(context.to_string().chars().count() <= 2048);
    assert_eq!(context["truncated"], true);
    assert_eq!(context["areaCount"], 2);
    assert_eq!(context["areas"][0]["area"], "Cycles");
    let branch = w.handle(context["areas"][0]["contextRequest"].clone())?;
    assert_eq!(branch["notes"][0]["id"], "@1");
    Ok(())
}

#[test]
fn browse_and_filters_do_not_require_unrelated_attachments() -> Result<()> {
    let dir = tempdir()?;
    let ws = Workspace::open(dir.path(), false)?;
    ws.handle(json!({"op":"open","objective":"Bounded reads"}))?;
    let note = ws.handle(json!({
        "op":"write","area":"Drafts","title":"Draft",
        "content":format!("{}needle", "α".repeat(9000))
    }))?;
    ws.handle(json!({"op":"write","area":"Cases","content":"needle"}))?;
    let hits = ws.handle(json!({"op":"search","query":"needle","projectFiles":false}))?;
    assert_eq!(hits["total"], 2);
    assert_eq!(hits["hits"][1]["id"], note["id"]);
    assert_eq!(hits["hits"][1]["field"], "content");

    rusqlite::Connection::open(dir.path().join(".propolis/workspace.sqlite3"))?
        .execute("DELETE FROM attachments", [])?;
    let browse = ws.handle(json!({"op":"search","kind":"document","limit":1}))?;
    assert_eq!(browse["total"], 2);
    let page = ws.handle(browse["pageRequest"].clone())?;
    assert_eq!(page["hits"][0]["id"], note["id"]);
    assert_eq!(
        page["hits"][0]["pin"],
        json!({"root":note["root"],"id":note["id"],"revision":1})
    );
    assert!(ws.handle(page["hits"][0]["readRequest"].clone()).is_err());
    assert!(ws.handle(json!({"op":"search","query":"needle"})).is_err());
    let cases = ws.handle(json!({"op":"search","query":"needle","area":"Cases"}))?;
    assert_eq!(cases["total"], 1);
    fs::write(
        dir.path().join("Local.lean"),
        "theorem needle : True := trivial",
    )?;
    let files = ws.handle(json!({"op":"search","kind":"file","query":"needle"}))?;
    assert_eq!(files["hits"][0]["name"], "needle");
    Ok(())
}

#[test]
fn moving_pages_offer_a_fresh_start_instead_of_repeating_hits() -> Result<()> {
    let dir = tempdir()?;
    let ws = Workspace::open(dir.path(), true)?;
    ws.handle(json!({"op":"open","objective":"Paging"}))?;
    for n in 1..=3 {
        ws.handle(json!({"op":"write","area":"Cases","content":format!("Step {n}")}))?;
    }
    for op in ["search", "library"] {
        let query = json!({"op":op,"area":"Cases","limit":1,"projectFiles":false});
        let first = ws.handle(query.clone())?;
        let page = &first["pageRequest"];
        assert!(page["pageGuard"].is_string());
        ws.handle(json!({"op":"write","area":"Other","content":"Outside"}))?;
        let second = ws.handle(page.clone())?;
        assert_ne!(first["hits"][0]["id"], second["hits"][0]["id"]);
        ws.handle(json!({"op":"write","area":"Cases","content":"Newest"}))?;
        let moved = ws.handle(page.clone())?;
        assert_eq!(moved["status"], "changed");
        assert!(moved["hits"].is_null());
        let restart = &moved["restartRequest"];
        assert_eq!(restart["area"], "Cases");
        assert_eq!(restart["projectFiles"], false);
        assert!(restart["offset"].is_null() && restart["pageGuard"].is_null());
        let current = ws.handle(restart.clone())?;
        assert_eq!(current["hits"][0]["title"], "Newest");
        assert_eq!(current, ws.handle(query)?);
    }
    Ok(())
}

#[test]
fn library_ranks_and_pages_across_independent_investigations() -> Result<()> {
    let dir = tempdir()?;
    let ws = Workspace::open(dir.path(), true)?;
    for title in ["One", "Two", "Three"] {
        let opened = ws.handle(json!({"op":"open","objective":title}))?;
        ws.handle(json!({
            "op":"write","root":opened["root"],"title":"Local entry",
            "content":format!("{}needle", "a".repeat(9000))
        }))?;
    }
    let mut query = json!({"op":"library","query":"needle","limit":1});
    for title in ["Three", "Two", "One"] {
        let page = ws.handle(query)?;
        assert_eq!(page["total"], 3);
        let hit = &page["hits"][0];
        assert_eq!(hit["id"], "@1");
        assert_eq!(hit["investigation"], title);
        assert_eq!(hit["leadOnly"], true);
        assert!(hit["pin"].is_null());
        assert_eq!(ws.handle(hit["readRequest"].clone())?["root"], hit["root"]);
        query = page["pageRequest"].clone();
    }
    assert!(query.is_null());
    Ok(())
}

#[test]
fn library_search_requires_opt_in_and_returns_source_not_a_proof() -> Result<()> {
    let dir = tempdir()?;
    let ws = Workspace::open(dir.path(), true)?;
    let find = |query: &str| {
        ws.handle(json!({
            "op":"search","mathlib":true,"projectFiles":false,
            "query":query,"limit":1
        }))
    };
    ws.handle(json!({"op":"open","objective":"Algebra"}))?;
    assert!(find("").is_err());
    assert_eq!(find("Sample.add_self")?["mathlibAvailable"], false);
    let lib = dir.path().join(".lake/packages/mathlib/Mathlib");
    fs::create_dir_all(&lib)?;
    fs::write(
        lib.join("A.lean"),
        "-- Sample.add_self\n#check Sample.add_self",
    )?;
    let declaration = "theorem add_self (x : ℕ := 0) (h : x ≤ 0) :\n  x + x = 0";
    let source = format!(
        "namespace Sample\nlemma add_self_extra : True := trivial\n{declaration} := by omega\nend Sample"
    );
    fs::write(lib.join("B.lean"), &source)?;
    fs::write(lib.join("C.lean"), &source)?;
    fs::write(
        lib.parent().unwrap().join("Excluded.lean"),
        "theorem Sample.add_self : False := by sorry",
    )?;
    let ordinary = ws.handle(json!({"op":"search","query":"Sample.add_self"}))?;
    assert_eq!(ordinary["total"], 0, "{ordinary}");
    // An explicit false must survive a round trip through the next page.
    fs::write(
        dir.path().join("Local.lean"),
        "theorem Sample.add_self : True := trivial",
    )?;
    let reply = find("Sample.add_self")?;
    assert_eq!(reply["total"], 2, "duplicate declarations must collapse");
    let best = &reply["hits"][0];
    assert_eq!(best["module"], "Mathlib.B");
    assert_eq!(best["scope"], "mathlib");
    assert_eq!(best["path"], ".lake/packages/mathlib/Mathlib/B.lean");
    assert_eq!(best["line"], 3);
    assert_eq!(best["signature"], declaration);
    assert_eq!(best["name"], "Sample.add_self");
    assert_eq!(best["leadOnly"], true);
    assert!(best["pin"].is_null() && best["readRequest"].is_null());
    let page = &reply["pageRequest"];
    assert_eq!(page["mathlib"], true);
    assert_eq!(page["projectFiles"], false);
    let more = ws.handle(page.clone())?;
    assert_eq!(more["total"], 2);
    assert_eq!(more["hits"][0]["name"], "Sample.add_self_extra");
    let mut oversized = page.clone();
    oversized["offset"] = json!(10_001);
    assert!(ws.handle(oversized).is_err());
    assert_eq!(find("Nat <= 0")?["hits"][0]["name"], "Sample.add_self");
    Ok(())
}

#[test]
fn long_declarations_never_present_a_clipped_type_as_complete() -> Result<()> {
    let dir = tempdir()?;
    fs::write(
        dir.path().join("Long.lean"),
        format!("lemma huge {} : True := trivial", "(α : ℕ) ".repeat(500)),
    )?;
    let ws = Workspace::open(dir.path(), true)?;
    ws.handle(json!({"op":"open","objective":"Long declaration"}))?;
    let output = ws.handle(json!({"op":"search","query":"huge"}))?;
    let hit = &output["hits"][0];
    assert_eq!(hit["signatureTruncated"], true);
    assert!(hit["signature"].is_null());
    assert_eq!(hit["scope"], "project");
    Ok(())
}

#[cfg(unix)]
#[test]
fn mathlib_cannot_be_redirected_through_a_symlink() -> Result<()> {
    let dir = tempdir()?;
    let outside = tempdir()?;
    let lib = outside.path().join("mathlib/Mathlib");
    fs::create_dir_all(&lib)?;
    fs::write(lib.join("Proof.lean"), "lemma outside : True := trivial")?;
    fs::create_dir(dir.path().join(".lake"))?;
    std::os::unix::fs::symlink(outside.path(), dir.path().join(".lake/packages"))?;
    let ws = Workspace::open(dir.path(), true)?;
    ws.handle(json!({"op":"open","objective":"No redirects"}))?;
    let output = ws.handle(json!({"op":"search","mathlib":true,"query":"outside"}))?;
    assert_eq!(output["mathlibAvailable"], false);
    assert_eq!(output["total"], 0);
    Ok(())
}

#[test]
fn optional_math_tools_use_bounded_explicit_programs() -> Result<()> {
    let dir = tempdir()?;
    let ws = Workspace::open(dir.path(), true)?;
    ws.handle(json!({"op":"open","objective":"Optional tools"}))?;
    let report = experiment::runtimes();
    for (language, program, expected) in [
        ("sympy", "import sympy as sp\nprint(sp.factorial(5))", "120"),
        (
            "sage",
            "from sage.all import factorial\nprint(factorial(5))",
            "120",
        ),
        ("z3", "(assert false)\n(check-sat)\n", "unsat"),
        ("gp", "print(5!)\n", "120"),
    ] {
        assert!(report[language]["available"].is_boolean());
        let saved = ws.handle(json!({"op":"write","language":language,"content":program}))?;
        assert_eq!(saved["kind"], "program");
        assert_eq!(saved["language"], language);
        if report[language]["available"] == false && report[language]["executable"].is_string() {
            // A present interpreter may lack the package or fail its short probe.
            assert!(report[language]["error"].is_string());
            continue;
        }
        let run = ws.handle(json!({
            "op":"run","id":saved["id"],"revision":saved["revision"],"detail":true
        }))?;
        if report[language]["available"] == true {
            assert_eq!(run["status"], "finished", "{run}");
            assert_eq!(run["result"]["output"].as_str().unwrap().trim(), expected);
            assert!(run["result"]["environment"]["version"].is_string());
            assert_eq!(run["result"]["evidence"], "experimental");
        } else {
            assert_eq!(run["status"], "failed", "{run}");
            assert_eq!(run["result"]["phase"], "prepare");
            assert!(run["result"]["error"].is_string());
            assert!(report[language]["error"].is_string());
        }
    }
    Ok(())
}

#[test]
fn batch_languages_never_interpret_json_pins_as_commands() {
    for language in ["gp", "z3"] {
        let request = json!({"language":language,"source":"","inputs":[{"id":"@1"}]});
        let result = experiment::run(std::path::Path::new("."), &request, &AtomicBool::new(false));
        assert!(result.unwrap_err().to_string().contains("self-contained"));
    }
}
