use super::*;
use crate::{Link, model::Graph};

fn record(kind: &str, id: &str, links: &[(&str, &str)]) -> Record {
    Record {
        root: "root".into(),
        id: id.into(),
        body: match kind {
            "problem" => crate::Body::Problem(crate::Statement {
                formal: "True".into(),
                ..Default::default()
            }),
            "statement" => crate::Body::Statement(crate::Statement {
                formal: "True".into(),
                ..Default::default()
            }),
            _ => crate::Body::from(Kind::from(kind)),
        },
        revision: 1,
        version: 1,
        links: links
            .iter()
            .map(|&(rel, id)| Link {
                rel: rel.into(),
                id: id.into(),
                revision: 1,
                version: 1,
            })
            .collect(),
        ..Default::default()
    }
}

#[test]
fn focused_reads_follow_current_inputs_without_loading_other_objects() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    let mut base = record("definition", "base", &[]);
    let mut counter = record("proof", "counter", &[("refutes", "root")]);
    let proof = record(
        "proof",
        "proof",
        &[
            ("proves", "root"),
            ("uses", "helper"),
            ("requires", "premise"),
            ("inspired_by", "note"),
        ],
    );
    for r in [
        record("problem", "root", &[("uses", "pinned")]),
        base.clone(),
        record("definition", "helper", &[("uses", "base")]),
        record("statement", "premise", &[("uses", "base")]),
        proof,
        counter.clone(),
    ] {
        db.append(&r, "created")?;
    }
    // Simulate lost blobs outside the relevant subgraph. The premise's
    // own proof, an informal argument and the frozen input are excluded.
    for mut r in [
        record("note", "note", &[]),
        record("definition", "pinned", &[]),
        record("proof", "independent", &[("proves", "premise")]),
        record("argument", "argument", &[("proves", "root")]),
    ] {
        r.content = "x".repeat(9000);
        db.append(&r, "created")?;
    }
    db.db.execute("DELETE FROM attachments", [])?;
    assert_eq!(db.catalog()?.len(), 1);
    assert_eq!(db.head_revision("root", "root")?, 1);
    assert!(db.heads("missing")?.is_empty());
    assert!(db.heads("root").is_err());
    let ids = |id| -> Result<_> {
        Ok(db
            .focused("root", id)?
            .into_iter()
            .map(|r| r.id)
            .collect::<Vec<_>>())
    };
    assert_eq!(
        ids("root")?,
        ["root", "base", "helper", "premise", "proof", "counter"]
    );
    assert_eq!(
        ids("proof")?,
        ["root", "base", "helper", "premise", "proof"]
    );
    assert_eq!(ids("counter")?, ["root", "counter"]);
    assert!(ids("unknown")?.is_empty());
    // A create needs only the linked heads and their inputs. Duplicates
    // must not surface twice and a link to the root must not fetch proofs.
    assert!(db.inputs("root", &[])?.is_empty());
    let links = db.inputs("root", &["root", "helper", "helper", "missing"])?;
    assert_eq!(
        links.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["root", "base", "helper"]
    );
    assert!(db.inputs("other", &["root", "base"])?.is_empty());
    assert!(db.inputs("root", &["independent"]).is_err());
    counter.revision = 2;
    counter.version = 2;
    counter.links[0].id = "premise".into();
    db.append(&counter, "edited")?;
    assert!(!ids("root")?.contains(&counter.id));
    base.version = 2;
    base.revision = 2;
    db.append(&base, "edited")?;
    let graph = Graph::new(db.focused("root", "root")?);
    assert!(graph.stale.contains("proof"));
    assert!(!graph.stale.contains("root"));
    Ok(())
}

#[test]
fn change_graph_includes_competing_proofs_and_only_required_input_chains() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    let mut subject = record(
        "statement",
        "claim",
        &[("related", "hint"), ("uses", "definition")],
    );
    for r in [
        record("definition", "definition", &[]),
        subject.clone(),
        record("proof", "proof", &[("proves", "claim")]),
        record("proof", "opposite", &[("refutes", "claim")]),
        record(
            "note",
            "hint",
            &[("related", "claim"), ("related", "broken")],
        ),
        record("note", "side", &[]),
        record("note", "fresh", &[("input", "claim"), ("input", "side")]),
        record("note", "tail", &[("input", "fresh")]),
        record("note", "changed", &[]),
        record("note", "stale", &[("input", "claim"), ("input", "changed")]),
        record("note", "stale-tail", &[("input", "stale")]),
        record("definition", "prerequisite", &[]),
        record("definition", "added", &[("uses", "prerequisite")]),
    ] {
        db.append(&r, "created")?;
    }
    let mut changed = record("note", "changed", &[]);
    changed.version = 2;
    changed.revision = 2;
    db.append(&changed, "edited")?;
    // Neither following a soft cycle nor visiting all users of an added
    // reference should pull a broken, unrelated object into the edit.
    let mut broken = record("note", "broken", &[("input", "added")]);
    broken.content = "x".repeat(9000);
    db.append(&broken, "created")?;
    db.db.execute("DELETE FROM attachments", [])?;
    let metadata = Graph::new(db.for_metadata("root", "claim")?);
    assert_eq!(metadata.records.len(), 3);
    for id in ["claim", "definition", "hint"] {
        metadata.get(id)?;
    }
    assert!(metadata.get("proof").is_err());
    assert!(metadata.get("opposite").is_err());
    let graph = Graph::new(db.for_change("root", "claim", &["added", "added"])?);
    graph.current("added")?;
    graph.current("fresh")?;
    assert!(graph.stale.contains("stale-tail"));
    assert!(graph.get("broken").is_err());
    subject.revision = 2;
    subject.version = 2;
    let (_, invalidated) = graph.replacing(&subject)?;
    assert_eq!(invalidated, ["fresh", "opposite", "proof", "tail"]);
    Ok(())
}

#[test]
fn unrelated_heads_and_edges_do_not_increase_change_query_work() -> Result<()> {
    use rusqlite::StatementStatus;
    let db = Store::open(Path::new("."), true)?;
    db.append(&record("note", "base", &[]), "created")?;
    db.append(&record("note", "user", &[("input", "base")]), "created")?;
    db.append(&record("note", "other", &[]), "created")?;
    // Compare executed SQLite instructions instead of machine-dependent
    // elapsed times. An unindexed reverse walk would visit every edge.
    let steps = || -> Result<i32> {
        let mut sql = db.db.prepare(&dependency_sql(CHANGE, SUBJECT_LINKS))?;
        let mut rows = sql.query(params!["root", "base", "[]"])?;
        assert!(rows.next()?.is_some());
        assert!(rows.next()?.is_some());
        assert!(rows.next()?.is_none());
        drop(rows);
        Ok(sql.get_status(StatementStatus::VmStep))
    };
    let before = steps()?;
    let tx = db.transaction()?;
    for i in 0..1000 {
        db.append(
            &record("note", &format!("other-{i}"), &[("input", "other")]),
            "created",
        )?;
    }
    tx.commit()?;
    let after = steps()?;
    assert!(
        after < before * 2,
        "query grew from {before} to {after} instructions"
    );
    Ok(())
}

#[test]
fn numbering_is_local_numeric_and_independent_of_record_contents() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    assert_eq!(db.next_id("root")?, "@1");
    for id in ["@9", "@12", "@018", "@0003", "@+44", "@22a", "abc"] {
        let mut note = record("note", id, &[]);
        note.content = "x".repeat(9000);
        db.append(&note, "created")?;
    }
    db.db.execute("DELETE FROM attachments", [])?;
    assert_eq!(db.next_id("root")?, "@19");
    assert_eq!(db.head_revision("root", "@018")?, 1);
    assert!(db.head_revision("other", "@018").is_err());
    assert_eq!(db.next_id("other")?, "@1");
    db.append(&record("note", "@18446744073709551614", &[]), "created")?;
    assert_eq!(db.next_id("root")?, "@18446744073709551615");
    db.append(&record("note", "@18446744073709551615", &[]), "created")?;
    assert!(db.next_id("root").is_err());
    Ok(())
}

fn job(id: &str, r: &Record) -> Job {
    serde_json::from_value(json!({"id":id,"root":r.root,"subject":r.id,"lane":"lean","version":r.version,
        "revision":r.revision,"epoch":"epoch","environment":"env","mode":"certify","status":"queued"})).unwrap()
}

#[test]
fn program_evidence_binds_the_ordered_inputs_and_prior_output() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    let goal = record("problem", "root", &[]);
    let first = record("experiment", "@1", &[]);
    let child = record("experiment", "@2", &[("input", "root"), ("input", "@1")]);
    for item in [&goal, &first, &child] {
        db.append(item, "write")?;
    }
    let mut prior = job("prior", &first);
    prior.lane = Lane::Program;
    db.submit(&mut prior, &json!({}))?;
    db.claim_for_test(&mut prior)?;
    db.finish_fixture(
        &mut prior,
        &json!({"status":"finished","output":"original"}),
    )?;
    let mut run = job("run", &child);
    run.lane = Lane::Program;
    run.timeout_ms = Some(3000);
    let graph = Graph::new(vec![goal, first]);
    run.request = serde_json::to_value(graph.program(&db, &child, run.timeout_ms, 100)?)?;
    let mut inputs = run.request["inputs"].as_array().unwrap().clone();
    let verify = |inputs: &[Value]| run.validate_program_inputs(&db, Some(&child), inputs);
    verify(&inputs)?;
    assert!(verify(&inputs[..1]).is_err());
    inputs.swap(0, 1);
    assert!(verify(&inputs).is_err());
    inputs.swap(0, 1);
    inputs[1]["result"]["output"] = json!("changed");
    assert!(verify(&inputs).is_err());
    Ok(())
}

#[test]
fn browsing_uses_previews_but_selected_and_search_reads_require_real_objects() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    let mut note = record("note", "note", &[]);
    note.content = "🙂".repeat(3000);
    let mut program = record("experiment", "test", &[("input", "root")]);
    program.body = crate::Body::Program {
        language: String::new(),
        witness: Some(json!({"n":17})),
    };
    for r in [&record("problem", "root", &[]), &note, &program] {
        db.append(r, "created")?;
    }
    let mut run = job("run", &program);
    run.lane = Lane::Program;
    db.submit(&mut run, &json!({}))?;
    db.claim_for_test(&mut run)?;
    let result = json!({"status":"finished","stdout":"x".repeat(9000)});
    db.finish_fixture(&mut run, &result)?;
    let view = |q: Value| db.view_rows("root", &serde_json::from_value(q)?, None);
    let focus = json!({"op":"context","id":"test"});
    let focused = view(focus.clone())?;
    assert_eq!(
        focused.iter().map(|r| r.id()).collect::<Vec<_>>(),
        ["root", "test"]
    );
    assert_eq!(focused[1].render()?["result"], result);
    db.db.execute("DELETE FROM attachments", [])?;
    for op in ["context", "graph", "snapshot", "search", "library"] {
        let rows = view(json!({"op":op}))?;
        assert_eq!(rows[1].render()?["preview"], true);
        assert!(rows[1].render()?["content"].as_str().unwrap().len() < 520);
        assert_eq!(rows[2].render()?["status"], "finished");
        assert_eq!(rows[2].render()?["job"]["id"], "run");
        assert_eq!(rows[2].render()?["witness"]["n"], 17);
        assert_eq!(rows[2].render()?["preview"], true);
        assert!(rows[2].render()?["result"].get("stdout").is_none());
    }
    assert!(view(json!({"op":"context","detail":true})).is_ok());
    assert!(view(focus).is_err());
    assert!(view(json!({"op":"context","id":"note"})).is_err());
    let q = serde_json::from_value(json!({"op":"search","query":"needle"}))?;
    assert!(
        db.search("root", &mut crate::views::Search::new(&q)?, None)
            .is_err()
    );
    Ok(())
}

#[test]
fn review_and_text_search_load_exact_program_inputs_within_the_snapshot() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    let goal = record("problem", "root", &[]);
    let program = record("experiment", "@1", &[]);
    let mut note = record("note", "@2", &[]);
    note.content = "long evidence ".repeat(700);
    let summary = record("note", "@3", &[("input", "@1"), ("input", "@2")]);
    for r in [&goal, &program, &note, &summary] {
        db.append(r, "created")?;
    }
    let mut run = job("run", &program);
    run.lane = Lane::Program;
    db.submit(&mut run, &json!({}))?;
    db.claim_for_test(&mut run)?;
    let output = format!("{}boundary", "x".repeat(9000));
    db.finish_fixture(&mut run, &json!({"status":"finished","output":output}))?;
    let q =
        serde_json::from_value(json!({"op":"search", "query":"boundary", "projectFiles":false}))?;
    let mut search = crate::views::Search::new(&q)?;
    db.search("root", &mut search, None)?;
    let found = search.finish(Path::new("."));
    assert_eq!(found["hits"][0]["field"], "output");
    assert_eq!(
        found["hits"][0]["pin"],
        json!({"root":"root","id":"@1","revision":1})
    );
    let mut review: crate::protocol::Query = serde_json::from_value(json!({
        "op":"context","id":"@3","review":true,"budget":32768
    }))?;
    let rows = db.view_rows("root", &review, None)?;
    assert_eq!(rows[1].render()?["result"]["output"], output);
    assert_eq!(rows[2].render()?["content"], note.content);
    review.budget = Some(1024);
    let small = db.view_rows("root", &review, None)?;
    assert_eq!(small[1].render()?["preview"], true);
    assert_eq!(small[2].render()?["preview"], true);
    Ok(())
}

#[test]
fn area_view_follows_input_closure_and_proofs_across_areas() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    let mut base = record("definition", "base", &[]);
    let mut statement = record("statement", "claim", &[("uses", "lemma")]);
    statement.area = "A".into();
    statement.content = "x".repeat(9000);
    let proof = record("proof", "proof", &[("proves", "claim")]);
    for r in [
        record("problem", "root", &[]),
        base.clone(),
        record("definition", "lemma", &[("uses", "base")]),
        statement,
        proof.clone(),
        record("note", "unrelated", &[]),
    ] {
        db.append(&r, "created")?;
    }
    let mut check = job("check", &proof);
    db.submit(&mut check, &json!({}))?;
    db.claim_for_test(&mut check)?;
    db.finish_fixture(
        &mut check,
        &json!({"status":"checked","source":"x".repeat(9000),"proofTrace":{"steps":[]},
        "verification":{"freshReplay":true,"kernelReplay":true,"environment":"env",
        "sourceHash":crate::digest("x".repeat(9000)),"targetHash":"target","theorem":proof.lean_name()}}),
    )?;
    let live = Some(crate::model::Live {
        epoch: "epoch",
        environment: &|| Ok("env"),
    });
    let view = || {
        db.view_rows(
            "root",
            &serde_json::from_value(json!({"op":"context","area":"A"}))?,
            live,
        )
    };
    let rows = view()?;
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[3].render()?["id"], "claim");
    assert_eq!(rows[3].render()?["status"], "replayed");
    assert_eq!(rows[4].render()?["certified"], true);
    assert_eq!(
        rows[4].render()?["check"]["verification"]["target"],
        "claim"
    );
    assert!(rows[4].render()?["check"].get("source").is_none());
    for compact in [false, true] {
        let q = serde_json::from_value(json!({"op":"snapshot","root":"root","compact":compact}))?;
        let rows = db.view_rows("root", &q, live)?;
        assert!(rows[4].facts.check.is_none());
        let snapshot = crate::views::query(&q, &rows, &[])?;
        assert_eq!(snapshot["records"][3]["status"], "replayed");
        let card = &snapshot["records"][4];
        assert_eq!(card["certified"], true);
        assert_eq!(card["job"]["id"], "check");
        assert_eq!(card.get("proofTrace").is_some(), !compact);
    }
    assert!(db.has_checks("epoch", "root")?);
    assert!(!db.has_checks("epoch", "other")?);
    base.version = 2;
    base.revision = 2;
    db.append(&base, "edited")?;
    let rows = view()?;
    assert_eq!(rows[2].render()?["status"], "stale");
    assert_eq!(rows[3].render()?["status"], "stale");
    assert!(rows[2].render()?.get("changedInputs").is_none());
    let read = db.read_selected("root", "claim", &Default::default(), live)?;
    assert_eq!(
        read["changedInputs"],
        json!([{
            "root":"root","id":"lemma","rel":"uses","revision":1,"version":1
        }])
    );
    Ok(())
}

#[test]
fn scratch_results_remain_history_only() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    let goal = record("problem", "root", &[]);
    db.append(&goal, "created")?;
    let mut trial = job("trial", &goal);
    trial.scratch = true;
    trial.objective_version = Some(1);
    db.submit(&mut trial, &json!({}))?;
    db.claim_for_test(&mut trial)?;
    db.finish_job(&mut trial, &json!({"status":"checked"}))?;
    assert!(!db.sealed(&goal)?);
    assert!(!db.has_checks("epoch", "root")?);
    assert!(db.latest_result(&goal)?.is_none());
    assert!(db.certificate(&goal, "epoch", "env")?.is_none());
    assert_eq!(db.events("root", None, 10)?.len(), 1);
    assert_eq!(db.jobs_for("root", None, 10, 0, None)?[0].id, "trial");
    assert_eq!(
        db.job("trial", true)?.attempt.result.unwrap().status.name(),
        "checked"
    );
    Ok(())
}

#[test]
fn certificate_uses_latest_attempt_for_this_epoch_environment_and_version() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    let mut r = record("proof", "proof", &[("proves", "root")]);
    assert!(db.latest(&r)?.is_none());
    for (id, key, value, outcome) in [
        ("first", "mode", "certify", "checked"),
        ("second", "mode", "certify", "checked"),
        ("foreign", "epoch", "prior", "checked"),
        ("old", "environment", "other", "checked"),
        ("fast", "mode", "development", "checked"),
        ("fail", "mode", "check", "failed"),
    ] {
        let mut j = job(id, &r);
        let mut fields = json!(j);
        fields[key] = json!(value);
        j = serde_json::from_value(fields)?;
        db.submit(&mut j, &json!({"body":id}))?;
        db.claim_for_test(&mut j)?;
        db.finish_fixture(&mut j, &json!({"status":outcome}))?;
    }
    r.revision = 2;
    let latest = db.latest(&r)?.unwrap();
    assert_eq!(latest.id, "fail");
    assert!(latest.result.is_none());
    let cert = db.certificate(&r, "epoch", "env")?.unwrap();
    assert_eq!(cert.id, "second");
    assert_eq!(cert.request["body"], "second");
    assert_eq!(cert.attempt.result.unwrap().status.name(), "checked");
    assert!(db.certificate(&r, "epoch", "new")?.is_none());
    let mut recertify = job("recertify", &r);
    db.submit(&mut recertify, &json!({}))?;
    db.finish_fixture(&mut recertify, &json!({"status":"failed"}))?;
    assert!(db.certificate(&r, "epoch", "env")?.is_none());
    assert_eq!(
        db.job("second", false)?
            .attempt
            .result
            .unwrap()
            .status
            .name(),
        "checked"
    );
    r.version = 2;
    assert!(db.certificate(&r, "epoch", "env")?.is_none());
    assert!(db.latest(&r)?.is_none());
    Ok(())
}

#[test]
fn objective_seal_commits_and_rolls_back_with_the_successful_result() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    let mut goal = record("problem", "root", &[]);
    db.append(&goal, "created")?;
    let mut j = job("validation", &goal);
    j.objective_version = Some(1);
    j.mode = Some(crate::lean::Mode::Check);
    db.submit(
        &mut j,
        &json!({"mode":"check","pin":true,"target":"True","statementOnly":true}),
    )?;
    db.claim_for_test(&mut j)?;
    let tx = db.transaction()?;
    let hash = "a".repeat(64);
    let valid = json!({"status":"valid","objectiveHash":hash,"mode":"check","environment":"env",
        "statementOnly":true,"kernelReplay":true,"errors":[],"gaps":[],"goals":[],"axioms":[]});
    for (field, value) in [
        ("kernelReplay", json!(false)),
        ("errors", json!(["failed"])),
        ("gaps", json!(["incomplete"])),
        ("goals", json!(["⊢ True"])),
        ("statementOnly", json!(false)),
        ("mode", json!("certify")),
        ("environment", json!("other")),
        ("axioms", json!(["sorryAx"])),
        ("importCheck", json!({})),
        ("error", json!("interrupted")),
    ] {
        let mut bad = valid.clone();
        bad[field] = value;
        assert!(db.finish_job(&mut j, &bad).is_err(), "{field}");
        assert!(!db.sealed(&goal)?);
    }
    db.finish_job(&mut j.clone(), &valid)?;
    assert!(db.sealed(&goal)?);
    tx.rollback()?;
    assert!(!db.sealed(&goal)?);
    db.finish_job(&mut j, &json!({"status":"failed"}))?;
    assert!(!db.sealed(&goal)?);
    let submit = |id: &str, subject: &str| -> Result<_> {
        let r = record("proof", subject, &[("proves", "root")]);
        db.append(&r, "created")?;
        let mut job = job(id, &r);
        job.objective_version = Some(1);
        job.target = Some(JobLink {
            root: goal.id.clone(),
            link: r.target().unwrap().clone(),
        });
        db.submit(&mut job, &json!({"mode":"certify","target":"True","name":r.lean_name(),"draft":r.content,"objective":"proves"}))?;
        db.claim_for_test(&mut job)?;
        Ok((job, r.lean_name()))
    };
    let receipt = |name: &str, objective: Value| {
        json!({"status":"checked","source":"test","verification":{
        "theorem":name,"environment":"env","objectiveHash":objective,"sourceHash":crate::digest("test"),
        "targetHash":"target","kernelReplay":true,"freshReplay":true}})
    };
    let (mut proof, name) = submit("proof", "@1")?;
    let mut contradictory = receipt(&name, json!(hash));
    contradictory["kernelReplay"] = json!(false);
    assert!(db.finish_job(&mut proof, &contradictory).is_err());
    contradictory["kernelReplay"] = json!(true);
    contradictory["axioms"] = json!(["propext"]);
    contradictory["verification"]["axioms"] = json!([]);
    assert!(db.finish_job(&mut proof, &contradictory).is_err());
    assert!(!db.sealed(&goal)?);
    db.finish_job(&mut proof, &receipt(&name, json!(hash)))?;
    assert!(db.sealed(&goal)?);
    db.verify_objective("root", 1, &hash)?;
    let (mut other, name) = submit("changed", "@2")?;
    for invalid in [Value::Null, json!("b".repeat(64))] {
        assert!(db.finish_job(&mut other, &receipt(&name, invalid)).is_err());
        assert_eq!(db.job_summary("changed")?.status.name(), "running");
        db.verify_objective("root", 1, &hash)?;
    }
    goal.version = 2;
    assert!(!db.sealed(&goal)?);
    Ok(())
}

#[test]
fn new_workspaces_ignore_unpublished_files_but_preserve_damaged_databases() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join(".propolis");
    fs::create_dir(&dir)?;
    fs::write(dir.join(".tmp-abandoned"), b"unfinished")?;
    let path = dir.join("workspace.sqlite3");
    drop(Store::open(tmp.path(), false)?);
    assert!(Store::observer(tmp.path()).is_ok());
    fs::write(&path, b"")?;
    assert!(Store::open(tmp.path(), false).is_err());
    assert_eq!(path.metadata()?.len(), 0);
    fs::remove_file(&path)?;
    fs::write(dir.join("workspace.sqlite3-wal"), b"recovery")?;
    assert!(Store::open(tmp.path(), false).is_err());
    assert!(crate::portable::compatible(tmp.path(), SCHEMA_VERSION).is_err());
    fs::remove_file(dir.join("workspace.sqlite3-wal"))?;
    fs::create_dir(dir.join("before-schema-6-saved"))?;
    assert!(Store::open(tmp.path(), false).is_err());
    assert!(!path.exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn linked_storage_cannot_redirect_reads_writes_or_backups() -> Result<()> {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir()?;
    let original = tmp.path().join("original");
    let alias = tmp.path().join("alias");
    drop(Store::open(&original, false)?);
    fs::create_dir(&alias)?;
    let home = alias.join(".propolis");
    symlink(original.join(".propolis"), &home)?;
    let check = || {
        assert!(Store::open(&alias, false).is_err());
        assert!(Store::observer(&alias).is_err());
        assert!(Store::check_layout(&alias).is_err());
        assert!(crate::portable::compatible(&alias, SCHEMA_VERSION).is_err());
        let archive = tmp.path().join("copy.prop");
        assert!(crate::portable::pack(&alias, &archive).is_err());
        assert!(!archive.exists());
    };
    check();
    fs::remove_file(&home)?;
    fs::create_dir(&home)?;
    symlink(original.join(DB), alias.join(DB))?;
    check();
    fs::remove_file(alias.join(DB))?;
    fs::copy(original.join(DB), alias.join(DB))?;
    for suffix in ["wal", "shm", "journal"] {
        let path = home.join(format!("workspace.sqlite3-{suffix}"));
        symlink(tmp.path().join("missing"), &path)?;
        check();
        fs::remove_file(path)?;
    }
    Store::check_layout(&original)?;
    Ok(())
}

#[test]
fn restore_history_recognizes_distinct_prior_values_only() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let store = Store::open(tmp.path(), false)?;
    let mut root = record("problem", "root", &[]);
    root.title = "Initial".into();
    root.updated = crate::now();
    store.append(&root, "open")?;
    let mut note = record("note", "@1", &[]);
    note.title = "Observation".into();
    for (i, content) in ["A", "B", "A", "B", "C", "C", "A"].iter().enumerate() {
        note.revision = i as i64 + 1;
        note.version = note.revision;
        note.content = content.to_string();
        note.agent = format!("writer-{i}");
        note.updated = crate::now();
        store.append(
            &note,
            if matches!(i, 0 | 1 | 4) {
                "write"
            } else {
                "restore"
            },
        )?;
    }
    Store::audit(tmp.path())?;
    note.revision += 1;
    note.version = note.revision;
    note.content = "No prior match".into();
    store.append(&note, "restore")?;
    let error = Store::audit(tmp.path()).err().expect("invalid restore");
    assert!(format!("{error:#}").contains("No matching prior revision"));
    Ok(())
}

#[test]
fn unsupported_workspaces_are_never_reinitialized() -> Result<()> {
    for version in [0, 1, 5, SCHEMA_VERSION + 1] {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path(), false)?;
        store.append(&record("problem", "root", &[]), "created")?;
        store.db.pragma_update(None, "user_version", version)?;
        drop(store);
        let path = temp.path().join(".propolis/workspace.sqlite3");
        let before = fs::read(&path)?;
        assert!(Store::open(temp.path(), false).is_err());
        assert!(Store::observer(temp.path()).is_err());
        assert_eq!(fs::read(path)?, before);
    }
    Ok(())
}

#[test]
fn rejected_open_preserves_uncheckpointed_wal_history() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path(), false)?;
    store
        .db
        .set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    store
        .db
        .pragma_update(None, "user_version", SCHEMA_VERSION + 1)?;
    drop(store);
    let home = temp.path().join(".propolis");
    let path = home.join("workspace.sqlite3");
    let wal = home.join("workspace.sqlite3-wal");
    let main = fs::read(&path)?;
    let frames = fs::read(&wal)?;
    assert!(!frames.is_empty());
    assert!(Store::open(temp.path(), false).is_err());
    assert_eq!(fs::read(path)?, main);
    assert_eq!(fs::read(wal)?, frames);
    Ok(())
}

#[test]
fn invalid_revision_cannot_advance_a_head_or_leave_partial_writes() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    let mut note = record("note", "@1", &[]);
    db.append(&note, "created")?;
    note.revision = 3;
    note.version = 3;
    note.content = "x".repeat(9000);
    assert!(db.append(&note, "edited").is_err());
    assert_eq!(db.focused("root", "@1")?[0].revision, 1);
    assert_eq!(db.events("root", None, 10)?.len(), 1);
    assert!(db.record("root", "@1", 3).is_err());
    let count: i64 = db
        .db
        .query_row("SELECT count(*) FROM attachments", [], |r| r.get(0))?;
    assert_eq!(count, 0);
    Ok(())
}

#[test]
fn rejects_misdirected_records_and_damaged_objects_before_reuse() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = Store::open(temp.path(), false)?;
    let mut first = record("note", "@1", &[]);
    first.content = "x".repeat(9000);
    db.append(&first, "created")?;
    db.append(&record("note", "@2", &[]), "created")?;
    db.db.execute(
        "UPDATE records SET data=(SELECT data FROM records WHERE id='@1') WHERE id='@2'",
        [],
    )?;
    assert!(db.record("root", "@2", 1).is_err());
    assert!(db.focused("root", "@2").is_err());
    assert!(db.heads("root").is_err());
    let value = serde_json::to_string(&first)?;
    let key = db.packed(value.clone())?;
    assert_eq!(db.packed(value.clone())?, key);
    db.db.execute(
        "UPDATE attachments SET bytes=?1 WHERE hash=?2",
        params![b"damaged".as_slice(), key.strip_prefix('#').unwrap()],
    )?;
    assert!(db.packed(value).is_err());
    Ok(())
}

#[test]
fn recovery_preserves_all_job_states_on_failure_and_never_loads_requests() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join(".propolis/workspace.sqlite3");
    let db = Store::open(temp.path(), false)?;
    let r = record("proof", "@1", &[("proves", "root")]);
    let mut first = job("a", &r);
    let mut second = job("b", &r);
    db.submit(&mut first, &json!({}))?;
    db.claim_for_test(&mut first)?;
    db.submit(&mut second, &json!({}))?;
    db.db.execute("UPDATE jobs SET request='#missing'", [])?;
    db.db
        .execute("UPDATE jobs SET metadata='{}' WHERE id='b'", [])?;
    drop(db);
    assert!(Store::open(temp.path(), false).is_err());
    let raw = Connection::open(&path)?;
    let status: String =
        raw.query_row("SELECT status FROM jobs WHERE id='a'", [], |row| row.get(0))?;
    assert_eq!(status, "running");
    raw.execute(
        "UPDATE jobs SET metadata=?1,result='preserve this' WHERE id='b'",
        [serde_json::to_string(&second)?],
    )?;
    drop(raw);
    assert!(Store::open(temp.path(), false).is_err());
    let raw = Connection::open(&path)?;
    let saved: String = raw.query_row("SELECT result FROM jobs WHERE id='b'", [], |r| r.get(0))?;
    assert_eq!(saved, "preserve this");
    raw.execute("UPDATE jobs SET result=NULL WHERE id='b'", [])?;
    drop(raw);
    let db = Store::open(temp.path(), false)?;
    for id in ["a", "b"] {
        assert_eq!(db.job(id, false)?.status.name(), "interrupted");
        assert!(db.job(id, true).is_err());
    }
    assert!(db.pick(Lane::Lean)?.is_none());
    let events = db.events("root", None, 20)?;
    assert_eq!(
        events.iter().filter(|e| e.status == "interrupted").count(),
        2
    );
    Ok(())
}

#[test]
fn missing_table_is_not_silently_recreated() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = Store::open(temp.path(), false)?;
    db.db.execute("DROP TABLE sealed", [])?;
    drop(db);
    assert!(Store::open(temp.path(), false).is_err());
    Ok(())
}

#[test]
fn archived_job_rejects_changed_input_and_misdirected_metadata() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    let r = record("proof", "@1", &[("proves", "root")]);
    let mut j = job("a", &r);
    let req = json!({"draft":"exact ⟨π⟩"});
    db.submit(&mut j, &req)?;
    assert_eq!(db.request_size(&j.id)?, req.to_string().len());
    assert_eq!(db.job("a", true)?.request, req);
    db.db
        .execute("UPDATE jobs SET request='{}' WHERE id='a'", [])?;
    assert!(db.job("a", true).is_err());
    assert_eq!(db.latest(&r)?.unwrap().id, "a");
    db.db.execute(
        "UPDATE jobs SET metadata=json_set(metadata,'$.id','b') WHERE id='a'",
        [],
    )?;
    assert!(db.latest(&r).is_err());
    let mut healthy = job("healthy", &r);
    let req = json!({"draft":"π".repeat(5000)});
    db.submit(&mut healthy, &req)?;
    assert_eq!(db.request_size(&healthy.id)?, req.to_string().len());
    assert_eq!(db.pick(Lane::Lean)?.unwrap().0.id, "healthy");
    assert!(db.job("a", true).is_err());
    Ok(())
}

#[test]
fn indexed_job_state_and_metadata_must_agree_for_every_reader() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    let proof = record("proof", "@1", &[("proves", "root")]);
    let mut saved = job("a", &proof);
    db.submit(&mut saved, &json!({}))?;
    db.claim_for_test(&mut saved)?;
    db.finish_fixture(&mut saved, &json!({"status":"checked"}))?;
    for (field, replacement) in [
        ("root", json!("other")),
        ("subject", json!("@2")),
        ("version", json!(2)),
        ("lane", json!("program")),
        ("status", json!("queued")),
    ] {
        let mut mismatched = json!(saved);
        mismatched[field] = replacement;
        db.db
            .execute("UPDATE jobs SET metadata=?1", [mismatched.to_string()])?;
        assert!(db.job("a", false).is_err(), "{field}");
        assert!(db.latest(&proof).is_err(), "{field}");
        assert!(db.jobs_for("root", None, 10, 0, None).is_err(), "{field}");
        assert!(db.certificate(&proof, "epoch", "env").is_err(), "{field}");
    }
    Ok(())
}

#[test]
fn a_valid_result_from_another_job_cannot_be_reused_as_a_proof() -> Result<()> {
    for size in [8, 9000] {
        let db = Store::open(Path::new("."), true)?;
        let proof = record("proof", "@1", &[("proves", "root")]);
        db.append(&record("problem", "root", &[]), "created")?;
        db.append(&proof, "created")?;
        for id in ["a", "b"] {
            let mut j = job(id, &proof);
            db.submit(&mut j, &json!({}))?;
            db.claim_for_test(&mut j)?;
            let result = json!({"status":"checked", "source":id.repeat(size)});
            db.finish_fixture(&mut j, &result)?;
            let reply = db.job(id, false)?;
            assert_eq!(reply.attempt.result.unwrap().into_wire(), result);
            assert!(reply.result_hash.is_none());
        }
        // The other result has a valid object digest and the same outcome.
        db.db.execute(
            "UPDATE jobs SET result=(SELECT result FROM jobs WHERE id='a') WHERE id='b'",
            [],
        )?;
        assert!(db.job("b", false).is_err());
        assert!(db.latest_result(&proof).is_err());
        assert!(db.certificate(&proof, "epoch", "env").is_err());
        let graph = Graph::new(db.focused("root", "@1")?);
        assert!(graph.stale.is_empty());
        assert!(
            graph
                .view(
                    &db,
                    Some(crate::model::Live {
                        epoch: "epoch",
                        environment: &|| Ok("env")
                    }),
                    &crate::protocol::Query::default()
                )
                .is_err()
        );
        for field in ["resultHash", "inputHash", "outcome"] {
            let tx = db.transaction()?;
            tx.execute(
                "UPDATE jobs SET metadata=json_remove(metadata,?1) WHERE id='a'",
                [format!("$.{field}")],
            )?;
            assert!(db.job("a", true).is_err(), "{field}");
            tx.rollback()?;
        }
    }
    Ok(())
}

#[test]
fn a_retired_job_cannot_be_revived_by_a_late_worker() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    let mut j = job("late", &record("proof", "@1", &[("proves", "root")]));
    j.objective_version = Some(1);
    let req = json!({"source": "x".repeat(9000)});
    db.submit(&mut j, &req)?;
    assert_eq!(
        j.input_hash.as_deref().unwrap(),
        digest(serde_json::to_vec(&req)?)
    );
    let (mut worker, request) = db.pick(Lane::Lean)?.unwrap();
    assert_eq!(request, req);
    assert_eq!(db.pending_jobs(None)?.len(), 1);
    assert!(
        db.finish_fixture(&mut j, &json!({"status":"cancelled"}))
            .is_err()
    );
    db.mark_running(&mut worker)?;
    let mut late = worker.clone();
    db.finish_fixture(&mut worker, &json!({"status":"superseded"}))?;
    assert!(db.pending_jobs(None)?.is_empty());
    assert!(
        db.finish_fixture(&mut late, &json!({"status":"checked"}))
            .is_err()
    );
    assert!(db.mark_running(&mut worker).is_err());
    assert_eq!(db.job("late", false)?.status.name(), "superseded");
    assert!(!db.sealed(&record("problem", "root", &[]))?);
    assert_eq!(db.events("root", None, 10)?.len(), 4);
    Ok(())
}

#[test]
fn malformed_event_returns_an_error_instead_of_panicking() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    db.append(&record("note", "@1", &[]), "created")?;
    db.db
        .execute("UPDATE events SET data=json_set(data,'$.seq',99)", [])?;
    assert!(db.events("root", Some(0), 10).is_err());
    db.db.execute("UPDATE events SET data='42'", [])?;
    assert!(db.events("root", Some(0), 10).is_err());
    Ok(())
}

#[test]
fn dependency_pages_load_only_the_affected_branch_and_its_inputs() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    for r in [
        record("problem", "root", &[]),
        record("note", "base", &[]),
        record("note", "side", &[]),
        record("note", "child", &[("uses", "base"), ("uses", "side")]),
        record("note", "end", &[("uses", "child")]),
        record("statement", "unrelated", &[]),
        record("proof", "competitor", &[("proves", "unrelated")]),
    ] {
        db.append(&r, "created")?;
    }
    let other = db.record("root", "unrelated", 1)?;
    db.submit(&mut job("other", &other), &json!({}))?;
    let review = serde_json::from_value(
        json!({"op":"context","root":"root","id":"unrelated","review":true}),
    )?;
    let sources = db.view_rows(
        "root",
        &review,
        Some(crate::model::Live {
            epoch: "epoch",
            environment: &|| panic!("review consulted the live Lean environment"),
        }),
    )?;
    assert_eq!(
        sources.iter().map(|r| r.id()).collect::<Vec<_>>(),
        ["root", "unrelated"]
    );
    assert!(sources.iter().all(|r| r.facts.job.is_none()));
    let document = db.read_selected(
        "root",
        "base",
        &crate::protocol::Query::default(),
        Some(crate::model::Live {
            epoch: "epoch",
            environment: &|| panic!("unrelated record triggered a Lean scan"),
        }),
    )?;
    assert_eq!(document["id"], "base");
    let q = serde_json::from_value(
        json!({"op":"context","root":"root","id":"base","offset":0,"limit":1}),
    )?;
    let rows = db.view_rows(
        "root",
        &q,
        Some(crate::model::Live {
            epoch: "epoch",
            environment: &|| panic!("unrelated verifier evidence reached page"),
        }),
    )?;
    let ids: Vec<_> = rows.iter().map(|r| r.id()).collect();
    assert_eq!(ids, ["root", "base", "side", "child", "end"]);
    let page = crate::views::query(&q, &rows, &[])?;
    assert_eq!(page["total"], 2);
    assert_eq!(page["dependents"][0]["id"], "child");
    Ok(())
}

#[test]
fn interrupted_revision_writes_leave_only_the_prior_commit() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut root = record("problem", "root", &[]);
    root.title = "Original".into();
    root.updated = crate::now();
    Store::open(tmp.path(), false)?.append(&root, "open")?;
    let mut note = record("note", "@1", &[("input", "root")]);
    note.title = "Large note".into();
    note.updated = crate::now();
    note.content = "a".repeat(16000);
    for table in ["attachments", "records", "heads", "head_inputs", "events"] {
        let db = Store::open(tmp.path(), false)?;
        db.db.execute_batch(&format!(
            "CREATE TEMP TRIGGER interrupt AFTER INSERT ON {table}
            BEGIN SELECT RAISE(ABORT, 'simulated interruption'); END;"
        ))?;
        let error = db.append(&note, "write").unwrap_err();
        assert!(
            format!("{error:#}").contains("simulated interruption"),
            "{table}: {error:#}"
        );
        drop(db);
        Store::audit(tmp.path())?;
        let reopened = Store::open(tmp.path(), false)?;
        assert_eq!(reopened.heads("root")?.len(), 1);
        assert!(
            !reopened
                .db
                .prepare("SELECT 1 FROM attachments")?
                .exists([])?
        );
    }
    Store::open(tmp.path(), false)?.append(&note, "write")?;
    Store::audit(tmp.path())?;
    Ok(())
}

#[test]
fn disk_full_preserves_the_last_commit() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    {
        let db = Store::open(tmp.path(), false)?;
        db.append(&record("problem", "root", &[]), "created")?;
        let pages: i64 = db.db.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        db.db.pragma_update(None, "max_page_count", pages)?;
        let mut note = record("note", "large", &[]);
        note.content = "x".repeat(2_000_000);
        let tx = db.transaction()?;
        let error = db.append(&note, "created").unwrap_err();
        assert!(format!("{error:#}").contains("full"), "{error:#}");
        drop(tx);
    }
    let db = Store::open(tmp.path(), false)?;
    assert_eq!(db.heads("root")?.len(), 1);
    db.append(&record("note", "large", &[]), "created")?;
    Ok(())
}

#[test]
fn portable_history_keeps_evidence_without_restarting_work() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let db = Store::open(dir, false)?;
    let mut root = record("problem", "root", &[]);
    root.title = "Identity".into();
    root.updated = crate::now();
    db.append(&root, "open")?;
    let mut proof = record("proof", "proof", &[("proves", "root")]);
    proof.title = "Identity proof".into();
    proof.updated = crate::now();
    db.append(&proof, "write")?;
    let req = json!({"name":proof.lean_name(),"draft":proof.content,"target":"True","objective":"proves","mode":"certify","extra":"a".repeat(12000)});
    let mut checked = job("done", &proof);
    checked.submitted = Some(crate::now());
    checked.updated = checked.submitted.clone();
    checked.objective_version = Some(1);
    checked.target = Some(JobLink {
        root: root.id.clone(),
        link: proof.target().unwrap().clone(),
    });
    db.submit(&mut checked, &req)?;
    db.claim_for_test(&mut checked)?;
    let result = json!({"status":"checked","objectiveHash":"a".repeat(64),"proofTrace":{"edges":[]},"source":"b".repeat(14000),
        "verification":{"sourceHash":crate::digest("b".repeat(14000)), "targetHash":"target", "theorem":proof.lean_name(),
        "objectiveHash":"a".repeat(64),"freshReplay":true,"kernelReplay":true,"environment":"env"}});
    let mut bad = result.clone();
    bad["verification"]["kernelReplay"] = json!(false);
    assert!(
        db.complete(&mut checked, &serde_json::from_value(bad)?)
            .is_err()
    );
    assert!(!db.sealed(&root)?);
    assert_eq!(db.job_summary("done")?.status, Phase::Running);
    db.complete(&mut checked, &serde_json::from_value(result.clone())?)?;
    let mut pending = job("pending", &proof);
    pending.submitted = Some(crate::now());
    pending.updated = pending.submitted.clone();
    pending.scratch = true;
    db.submit(&mut pending, &req)?;
    let events = db.events("root", None, 50)?;
    let archive = dir.join("saved.prop");
    let info = crate::portable::pack(dir, &archive)?;
    assert_eq!(info["scratchJobs"], 1);
    assert_eq!(db.job("pending", true)?.status.name(), "queued");
    let dest = dir.join("copy");
    crate::portable::restore(&archive, &dest)?;
    let restored = Store::open(&dest, false)?;
    assert_eq!(restored.events("root", None, 50)?, events);
    let history = restored.job("done", true)?;
    assert_eq!(history.request, req);
    assert_eq!(history.attempt.result.unwrap().into_wire(), result);
    assert!(history.epoch.is_none());
    assert_eq!(restored.job("pending", true)?.status.name(), "interrupted");
    assert!(restored.pick(Lane::Lean)?.is_none());
    assert!(restored.sealed(&root)?);
    for sql in [
        "DELETE FROM sealed",
        "DELETE FROM jobs WHERE id='done'",
        "DELETE FROM events WHERE json_extract(data,'$.kind')='job'",
    ] {
        let copy = tempfile::tempdir()?;
        crate::portable::restore(&archive, &copy.path().join("invalid"))?;
        let invalid = copy.path().join("invalid");
        Connection::open(invalid.join(".propolis/workspace.sqlite3"))?.execute(sql, [])?;
        assert!(Store::audit(&invalid).is_err(), "{sql}");
    }
    assert!(
        restored
            .verify_objective("root", 1, &"b".repeat(64))
            .is_err()
    );
    Ok(())
}

#[test]
fn mismatched_worker_evidence_cannot_create_a_seal() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    let root = record("problem", "root", &[]);
    db.append(&root, "open")?;
    let mut run = job("seal", &root);
    run.objective_version = Some(1);
    db.submit(&mut run, &json!({}))?;
    db.claim_for_test(&mut run)?;
    let bad = json!({"status":"valid","objectiveHash":"a".repeat(64),
        "verification":{"sourceHash":"source","targetHash":"target","theorem":"test",
        "environment":"env","kernelReplay":true,"objectiveHash":"b".repeat(64)}});
    let error = db.finish_job(&mut run, &bad).unwrap_err();
    assert!(error.to_string().contains("Conflicting objective hashes"));
    assert_eq!(db.job_summary("seal")?.status, Phase::Running);
    assert!(!db.sealed(&root)?);
    Ok(())
}

#[test]
fn filtered_search_and_document_updates_use_the_same_indexed_links() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    for r in [
        record("problem", "root", &[]),
        record("note", "base", &[]),
        record("note", "citation", &[("related", "base")]),
        record("statement", "claim", &[]),
        record("proof", "lemma", &[("proves", "claim")]),
        record("note", "unrelated", &[]),
        record("note", "detached", &[("input", "root")]),
    ] {
        db.append(&r, "created")?;
    }
    let q = serde_json::from_value(json!({"op":"search","root":"root","kind":"proof"}))?;
    let data = db.view_rows("root", &q, None)?;
    assert_eq!(
        data.iter().map(|r| r.id()).collect::<Vec<_>>(),
        ["root", "claim", "lemma"]
    );
    for id in ["base", "unrelated", "detached"] {
        let mut r = db.record("root", id, 1)?;
        r.links.clear();
        r.revision = 2;
        r.version = 2;
        r.content = "changed".into();
        db.append(&r, "edited")?;
    }
    let q = serde_json::from_value(json!({"op":"snapshot","root":"root","compact":true}))?;
    assert!(db.isolated_document("root", "base", &q)?.is_none());
    assert!(db.isolated_document("root", "unrelated", &q)?.is_some());
    assert!(db.isolated_document("root", "detached", &q)?.is_none());
    let q = serde_json::from_value(json!({"op":"context","root":"root","id":"base","limit":1}))?;
    assert!(
        !db.view_rows("root", &q, None)?
            .iter()
            .any(|r| r.id() == "citation")
    );
    Ok(())
}
