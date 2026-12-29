use super::*;
use crate::{Link, model::Graph};

fn record(kind: &str, id: &str, links: &[(&str, &str)]) -> Record {
    Record {
        root: "root".into(),
        id: id.into(),
        kind: kind.into(),
        revision: 1,
        version: 1,
        formal: if matches!(kind, "statement" | "problem") {
            "True".into()
        } else {
            String::new()
        },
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

fn job(id: &str, r: &Record) -> Value {
    json!({"id":id,"root":r.root,"subject":r.id,"lane":"lean","version":r.version,
        "revision":r.revision,"epoch":"epoch","environment":"env","mode":"certify","status":"queued"})
}

#[test]
fn certificate_uses_latest_success_for_this_epoch_environment_and_version() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    let mut r = record("proof", "proof", &[("proves", "root")]);
    assert!(db.latest(&r)?.is_none());
    for (id, key, value, outcome) in [
        ("first", "mode", "certify", "checked"),
        ("second", "mode", "certify", "checked"),
        ("foreign", "epoch", "prior", "checked"),
        ("old", "environment", "other", "checked"),
        ("fast", "mode", "development", "checked"),
        ("fail", "mode", "certify", "failed"),
    ] {
        let mut j = job(id, &r);
        j[key] = json!(value);
        db.submit(&mut j, &json!({"body":id}))?;
        db.finish_job(&mut j, &json!({"status":outcome}))?;
    }
    r.revision = 2;
    let latest = db.latest(&r)?.unwrap();
    assert_eq!(latest["id"], "fail");
    assert!(latest.get("result").is_none());
    let cert = db.certificate(&r, "epoch", "env")?.unwrap();
    assert_eq!(cert["id"], "second");
    assert_eq!(cert["request"]["body"], "second");
    assert_eq!(cert["result"]["status"], "checked");
    assert!(db.certificate(&r, "epoch", "new")?.is_none());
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
    j["objectiveVersion"] = json!(1);
    db.submit(&mut j, &json!({}))?;
    let tx = db.transaction()?;
    db.finish_job(&mut j.clone(), &json!({"status":"valid"}))?;
    assert!(db.sealed(&goal)?);
    tx.rollback()?;
    assert!(!db.sealed(&goal)?);
    db.finish_job(&mut j, &json!({"status":"failed"}))?;
    assert!(!db.sealed(&goal)?);
    let mut proof = job("proof", &record("proof", "@1", &[("proves", "root")]));
    proof["objectiveVersion"] = json!(1);
    db.submit(&mut proof, &json!({}))?;
    db.finish_job(&mut proof, &json!({"status":"checked"}))?;
    assert!(db.sealed(&goal)?);
    goal.version = 2;
    assert!(!db.sealed(&goal)?);
    Ok(())
}

#[test]
fn schema_one_backfill_is_atomic_and_uses_the_checked_proof_revision() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = Store::open(temp.path(), false)?;
    let root = record("problem", "root", &[]);
    let mut other = record("problem", "other", &[]);
    other.root = "other".into();
    // A large old proof successfully addressed root, then changed target.
    // In the other investigation the edit happened in reverse order.
    for (goal, first, last) in [(&root, "root", "side"), (&other, "side", "other")] {
        db.append(goal, "created")?;
        let mut side = record("statement", "side", &[]);
        side.root.clone_from(&goal.root);
        db.append(&side, "created")?;
        let mut proof = record("proof", "@1", &[("proves", first)]);
        proof.root.clone_from(&goal.root);
        proof.content = "x".repeat(9000);
        db.append(&proof, "created")?;
        let mut j = job(&goal.id, &proof);
        db.submit(&mut j, &json!({}))?;
        db.finish_job(&mut j, &json!({"status":"checked"}))?;
        proof.links[0].id = last.into();
        proof.version = 2;
        proof.revision = 2;
        db.append(&proof, "edited")?;
    }
    // A conditional proof of the other investigation does not lock it.
    let mut conditional = record("proof", "@2", &[("proves", "other"), ("requires", "side")]);
    conditional.root.clone_from(&other.root);
    db.append(&conditional, "created")?;
    let mut check = job("conditional", &conditional);
    db.submit(&mut check, &json!({}))?;
    db.finish_job(&mut check, &json!({"status":"checked"}))?;
    db.db.execute_batch(
        "DROP TABLE sealed; DROP TABLE head_inputs; DROP INDEX certificates; PRAGMA user_version=1;",
    )?;
    let data: String = db.db.query_row(
        "SELECT data FROM records WHERE root='root' AND id='@1' AND revision=1",
        [],
        |row| row.get(0),
    )?;
    let path = db
        .blobs
        .as_ref()
        .unwrap()
        .join(data.strip_prefix('#').unwrap());
    drop(db);
    let saved = fs::read(&path)?;
    fs::write(&path, b"damaged")?;
    assert!(Store::open(temp.path(), false).is_err());
    let raw = Connection::open(temp.path().join(".propolis/workspace.sqlite3"))?;
    assert_eq!(
        raw.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?,
        1
    );
    assert!(raw.prepare("SELECT * FROM head_inputs").is_err());
    drop(raw);
    fs::write(&path, saved)?;
    let db = Store::open(temp.path(), false)?;
    assert!(db.sealed(&root)?);
    assert!(!db.sealed(&other)?);
    assert_eq!(db.focused("root", "root")?.len(), 1);
    assert_eq!(db.focused("root", "side")?.len(), 2);
    assert_eq!(db.focused("other", "other")?.len(), 4);
    drop(db);
    assert!(Store::open(temp.path(), false)?.sealed(&root)?);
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
    let value = serde_json::to_value(&first)?;
    let key = db.packed(&value)?;
    let path = db
        .blobs
        .as_ref()
        .unwrap()
        .join(key.strip_prefix('#').unwrap());
    fs::write(path, b"damaged")?;
    assert!(db.packed(&value).is_err());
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
    db.mark_running(&mut first)?;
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
        "UPDATE jobs SET metadata=?1 WHERE id='b'",
        [second.to_string()],
    )?;
    drop(raw);
    let db = Store::open(temp.path(), false)?;
    for id in ["a", "b"] {
        assert_eq!(db.job(id, false)?["status"], "interrupted");
        assert!(db.job(id, true).is_err());
    }
    assert!(db.pick("lean")?.is_none());
    let events = db.events("root", None, 20)?;
    assert_eq!(
        events
            .iter()
            .filter(|e| e["status"] == "interrupted")
            .count(),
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
    let req = json!({"draft":"trivial"});
    j["inputHash"] = json!(digest(serde_json::to_vec(&req)?));
    db.submit(&mut j, &req)?;
    assert_eq!(db.job("a", true)?["request"], req);
    db.db
        .execute("UPDATE jobs SET request='{}' WHERE id='a'", [])?;
    assert!(db.job("a", true).is_err());
    assert_eq!(db.latest(&r)?.unwrap()["id"], "a");
    db.db.execute(
        "UPDATE jobs SET metadata=json_set(metadata,'$.id','b') WHERE id='a'",
        [],
    )?;
    assert!(db.latest(&r).is_err());
    assert!(db.pick("lean").is_err());
    Ok(())
}

#[test]
fn indexed_job_state_and_metadata_must_agree_for_every_reader() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    let proof = record("proof", "@1", &[("proves", "root")]);
    let mut saved = job("a", &proof);
    db.submit(&mut saved, &json!({}))?;
    db.finish_job(&mut saved, &json!({"status":"checked"}))?;
    for (field, replacement) in [
        ("root", json!("other")),
        ("subject", json!("@2")),
        ("version", json!(2)),
        ("lane", json!("program")),
        ("status", json!("queued")),
    ] {
        let mut mismatched = saved.clone();
        mismatched[field] = replacement;
        db.db
            .execute("UPDATE jobs SET metadata=?1", [mismatched.to_string()])?;
        assert!(db.job("a", false).is_err(), "{field}");
        assert!(db.latest(&proof).is_err(), "{field}");
        assert!(db.jobs_for("root", None, 10, 0).is_err(), "{field}");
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
            let result = json!({"status":"checked", "source":id.repeat(size)});
            db.finish_job(&mut j, &result)?;
            let reply = db.job(id, false)?;
            assert_eq!(reply["result"], result);
            assert!(reply.get("resultHash").is_none());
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
        assert!(graph.enrich(&db, "epoch", "env").is_err());
        // Existing databases predate output checksums. Keep their results
        // readable, still rejecting a contradictory outcome.
        db.db.execute(
            "UPDATE jobs SET metadata=json_remove(metadata,'$.resultHash') WHERE id='a'",
            [],
        )?;
        assert_eq!(db.job("a", false)?["result"]["source"], "a".repeat(size));
        db.db.execute(
            "UPDATE jobs SET result='{\"status\":\"failed\"}' WHERE id='a'",
            [],
        )?;
        assert!(db.job("a", false).is_err());
    }
    Ok(())
}

#[test]
fn a_retired_job_cannot_be_revived_by_a_late_worker() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    let mut j = job("late", &record("proof", "@1", &[("proves", "root")]));
    j["objectiveVersion"] = json!(1);
    let req = json!({"source": "x".repeat(9000)});
    db.submit(&mut j, &req)?;
    assert_eq!(j["inputHash"], digest(serde_json::to_vec(&req)?));
    let (mut worker, request) = db.pick("lean")?.unwrap();
    assert_eq!(request, req);
    assert!(db.busy()?);
    assert!(
        db.finish_job(&mut j, &json!({"status":"cancelled"}))
            .is_err()
    );
    db.mark_running(&mut worker)?;
    let mut late = worker.clone();
    db.finish_job(&mut worker, &json!({"status":"superseded"}))?;
    assert!(!db.busy()?);
    assert!(
        db.finish_job(&mut late, &json!({"status":"checked"}))
            .is_err()
    );
    assert!(db.mark_running(&mut worker).is_err());
    assert_eq!(db.job("late", false)?["status"], "superseded");
    assert!(!db.sealed(&record("problem", "root", &[]))?);
    assert_eq!(db.events("root", None, 10)?.len(), 4);
    Ok(())
}

#[test]
fn malformed_event_returns_an_error_instead_of_panicking() -> Result<()> {
    let db = Store::open(Path::new("."), true)?;
    db.append(&record("note", "@1", &[]), "created")?;
    db.db.execute("UPDATE events SET data='42'", [])?;
    assert!(db.events("root", Some(0), 10).is_err());
    Ok(())
}
