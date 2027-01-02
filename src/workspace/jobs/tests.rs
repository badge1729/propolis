use super::*;
use crate::store::Store;

fn sample(kind: &str) -> Record {
    Record {
        id: "@1".into(),
        root: "root".into(),
        body: crate::Body::from(crate::Kind::from(kind)),
        version: 1,
        revision: 1,
        ..Default::default()
    }
}

#[test]
fn only_the_claimed_job_can_commit_a_lane_appropriate_result() -> Result<()> {
    let base = tempfile::tempdir()?;
    let db = Store::open(base.path(), true)?;
    for (lane, verdict) in [("lean", "checked"), ("program", "finished")] {
        let job = json!({"id":lane,"root":"root","subject":"@1","version":1,
            "revision":1,"lane":lane,"status":"queued","scratch":true,"pins":[],
            "environment":"original"});
        let mut job = Job::from_metadata(serde_json::from_value(job)?, "root")?;
        db.submit(&mut job, &json!({}))?;
        let result = json!({"status":verdict});
        assert!(db.mark_running(&mut job).is_err());
        assert!(db.finish_fixture(&mut job, &result).is_err());
        let (mut worker, _) = db.pick(job.lane)?.unwrap();
        if lane == "lean" {
            assert!(db.finish_fixture(&mut worker, &result).is_err());
            db.mark_running(&mut worker)?;
        }
        assert!(db.mark_running(&mut worker).is_err());
        for (field, forged) in [
            ("scratch", json!(false)),
            ("environment", json!("replacement")),
            ("agent", json!("unrelated")),
            ("objectiveVersion", json!(1)),
            (
                "pins",
                json!([{"id":"@2","root":"root","version":1,"revision":1,"rel":"uses"}]),
            ),
        ] {
            let mut changed = json!(worker);
            changed[field] = forged;
            let mut changed = serde_json::from_value(changed)?;
            assert!(db.finish_fixture(&mut changed, &result).is_err(), "{field}");
        }
        for invalid in [
            "running",
            "unknown",
            if lane == "lean" {
                "finished"
            } else {
                "checked"
            },
        ] {
            assert!(
                db.finish_fixture(&mut worker, &json!({"status":invalid}))
                    .is_err()
            );
        }
        assert_eq!(db.job_summary(lane)?, worker);
        db.finish_fixture(&mut worker, &result)?;
        assert!(
            db.finish_fixture(&mut worker, &json!({"status":"failed"}))
                .is_err()
        );
        assert_eq!(db.job(lane, false)?.take_result()?.into_wire(), result);
    }
    Ok(())
}

#[test]
fn missing_and_cross_root_job_references_fail_closed() -> Result<()> {
    let base = tempfile::tempdir()?;
    let db = Store::open(base.path(), true)?;
    let pin = json!({"root":"root","id":"@1","revision":1,"version":1,"rel":"uses"});
    let job = json!({"id":"check","root":"root","subject":"@2","version":1,
        "revision":1,"lane":"lean","status":"queued","pins":[pin],"target":pin,"requires":[pin]});
    let mut job = Job::from_metadata(serde_json::from_value(job)?, "root")?;
    db.submit(&mut job, &json!({}))?;
    db.claim_for_test(&mut job)?;
    db.finish_fixture(&mut job, &json!({"status":"checked","reused":[pin]}))?;
    let tx = db.transaction()?;
    tx.execute("UPDATE jobs SET metadata=json_remove(metadata,'$.target.root','$.requires[0].root','$.pins[0].root')",[])?;
    assert!(db.job("check", true).is_err());
    tx.rollback()?;
    let tx = db.transaction()?;
    tx.execute(
        "UPDATE jobs SET metadata=json_set(metadata,'$.pins[0].root','other')",
        [],
    )?;
    assert!(db.job("check", false).is_err());
    tx.rollback()?;
    Ok(())
}

#[test]
fn queued_checks_coalesce_only_for_identical_requests() -> Result<()> {
    let project = tempfile::tempdir()?;
    let ws = Workspace::open(project.path(), true)?;
    let s = ws.shared.lock();
    let r = sample("definition");
    let mut req = json!({"mode":"check", "source":"def x := 3", "timeoutMs":1000});
    // Hold the scheduler lock to make the concurrent submissions deterministic.
    let tx = s.db.transaction()?;
    let (id, phase) = ws.enqueue(&s, &r, "env", "alice", &req)?;
    assert_eq!(phase, Phase::Queued);
    assert_eq!(ws.enqueue(&s, &r, "env", "bob", &req)?, (id, phase));
    let mut relabelled = r.clone();
    relabelled.revision += 1;
    assert!(ws.enqueue(&s, &relabelled, "env", "bob", &req).is_err());
    assert!(ws.enqueue(&s, &r, "changed", "bob", &req).is_err());
    req["timeoutMs"] = json!(5000);
    assert!(ws.enqueue(&s, &r, "env", "bob", &req).is_err());
    tx.rollback()?;
    Ok(())
}

#[test]
fn retries_never_join_a_cancelled_or_lost_lean_worker() -> Result<()> {
    let project = tempfile::tempdir()?;
    let ws = Workspace::open(project.path(), true)?;
    let r = sample("definition");
    let req = json!({"mode":"check","source":"def x := 3"});
    let submit = |s: &State| ws.enqueue(s, &r, "env", "agent", &req).map(|(id, _)| id);
    let mut s = ws.shared.lock();
    let first = submit(&s)?;
    let (mut worker, _) = s.db.pick(Lane::Lean)?.unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    s.running.insert(first.clone(), cancel.clone());
    assert_eq!(
        ws.enqueue(&s, &r, "env", "agent", &req)?,
        (first.clone(), worker.status)
    );
    drop(s);
    ws.cancel(None, &first)?;

    let mut s = ws.shared.lock();
    assert!(cancel.load(Ordering::Acquire));
    let retry = submit(&s)?;
    assert_ne!(retry, first);
    s.db.complete(
        &mut worker,
        &WorkerResult::terminal(Outcome::Cancelled, None),
    )?;
    s.running.remove(&first);
    assert_eq!(submit(&s)?, retry);

    // Claim the retry but simulate losing the worker before it writes a receipt.
    let (mut lost, _) = s.db.pick(Lane::Lean)?.unwrap();
    s.db.mark_running(&mut lost)?;
    let next = submit(&s)?;
    assert_ne!(next, retry);
    assert_eq!(s.db.job_summary(&retry)?.status, Phase::Interrupted);
    assert!(
        s.db.finish_fixture(&mut lost, &json!({"status":"checked"}))
            .is_err()
    );
    assert_eq!(s.db.latest(&r)?.unwrap().id, next);
    s.db.cancel_queued()?;
    Ok(())
}

#[test]
fn each_event_refers_to_its_own_job_even_at_the_same_revision() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ws = Workspace::open(dir.path(), true)?;
    ws.handle(json!({"op":"open","objective":"Event identity"}))?;
    let statement = ws.handle(json!({"op":"write","formal":"True"}))?;
    let root = statement["root"].as_str().unwrap();
    let first = {
        // Hold the scheduler lock to finish both attempts without invoking Lean.
        let state = ws.shared.lock();
        let subject = state.db.record(root, "@1", 1)?;
        let finish = |status: &str| -> Result<String> {
            let (id, _) = ws.enqueue(&state, &subject, "env", "agent", &json!({"mode":"check"}))?;
            let mut job = state.db.job_summary(&id)?;
            state.db.claim_for_test(&mut job)?;
            state
                .db
                .finish_fixture(&mut job, &json!({"status":status}))?;
            Ok(id)
        };
        let first = finish("valid")?;
        assert_ne!(first, finish("cancelled")?);
        first
    };
    let events = ws.handle(json!({"op":"events","root":root}))?;
    let finished = events["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["job"] == first && e["status"] == "finished")
        .unwrap();
    let receipt = ws.handle(finished["readRequest"].clone())?;
    assert_eq!(receipt["id"], first);
    assert_eq!(receipt["status"], "finished");
    assert_eq!(receipt["outcome"], "valid");
    assert_eq!(receipt["root"], root);
    Ok(())
}

#[test]
fn active_phases_share_the_same_reply_contract() -> Result<()> {
    for phase in ["queued", "starting", "running"] {
        for detail in [true, false] {
            let job = json!({"id":"j","root":"r","status":phase,"lane":"lean","subject":"@1","version":1,"revision":1});
            let q = Query {
                op: Op::Job,
                detail,
                route: crate::protocol::Route(Some(42)),
                ..Query::default()
            };
            let reply = render_job(serde_json::from_value(job)?, &q)?;
            assert_eq!(reply["status"], "pending");
            assert_eq!(reply["job"], json!({"id":"j","status":phase}));
            assert_eq!(reply["next"]["workspace"], "000000000000002a");
            assert_eq!(reply["next"]["job"], "j");
        }
    }
    Ok(())
}

#[test]
fn active_job_continuations_preserve_the_requested_page() -> Result<()> {
    let job = json!({"root":"root","id":"first","subject":"@1","status":"running",
        "revision":1,"version":1,"lane":"program"});
    for detail in [true, false] {
        let q: Query = serde_json::from_value(json!({
            "op":"job", "job":"first", "field":"output", "offset":4,
            "limit":2, "budget":1024,"waitMs":1,"detail":detail
        }))?;
        let waiting = render_job(serde_json::from_value(job.clone())?, &q)?;
        assert_eq!(waiting["status"], "pending");
        assert_eq!(waiting["job"]["status"], "running");
        assert_eq!(waiting["next"]["root"], "root");
        assert_eq!(waiting["next"]["wait"], true);
        let next: Query = serde_json::from_value(waiting["next"].clone())?;
        assert_eq!(next.detail, detail);
        assert_eq!(next.budget(), 1024);
        let mut finished = job.clone();
        finished["status"] = json!("finished");
        finished["result"] = json!({"status":"finished","output":"0123456789"});
        let page = render_job(serde_json::from_value(finished)?, &next)?;
        assert_eq!(page["text"], "45");
        assert_eq!(page["pageRequest"]["job"], "first");
        assert_eq!(page["pageRequest"]["offset"], 6);
    }
    Ok(())
}

#[test]
fn changed_queue_payload_is_rejected_before_launch() -> Result<()> {
    let project = tempfile::tempdir()?;
    let ws = Workspace::open(project.path(), true)?;
    let id = {
        let s = ws.shared.lock();
        let r = sample("experiment");
        s.db.append(&r, "created")?;
        let request = json!({"language":"shell","source":"echo original"});
        let (id, _) = ws.enqueue(&s, &r, "", "agent", &request)?;
        let changed = json!({"language":"shell","source":"echo wrong > launched"});
        let tx = s.db.transaction()?;
        tx.execute(
            "UPDATE jobs SET request=?1 WHERE id=?2",
            rusqlite::params![changed.to_string(), id],
        )?;
        tx.commit()?;
        id
    };
    ws.shared.ready.notify_all();
    let job = ws.shared.wait(None, &id, Some(5000), false, &|| false)?;
    assert_eq!(job.status, Phase::Failed, "{job:?}");
    assert!(
        job.attempt
            .result
            .unwrap()
            .error
            .as_deref()
            .is_some_and(|s| s.contains("input hash"))
    );
    assert!(!project.path().join("launched").exists());
    Ok(())
}

#[test]
fn job_completion_distinguishes_supersession_from_storage_failure() -> Result<()> {
    let project = tempfile::tempdir()?;
    let ws = Workspace::open(project.path(), true)?;
    let s = ws.shared.lock();
    let mut subject = sample("experiment");
    s.db.append(&subject, "created")?;
    let mut other = sample("note");
    other.id = "@2".into();
    other.content = "x".repeat(10000);
    s.db.append(&other, "created")?;
    let tx = s.db.transaction()?;
    tx.execute("DELETE FROM attachments", [])?;
    tx.commit()?;
    let job = json!({"id":"test","root":"root","subject":"@1","version":1,"revision":1,"lane":"program","status":"running"});
    let job = serde_json::from_value(job)?;
    let result = || Ok(WorkerResult::terminal(Outcome::Finished, None));
    assert_eq!(s.outcome(&job, result(), false)?.status.name(), "finished");
    assert_eq!(s.outcome(&job, result(), true)?.status.name(), "cancelled");
    subject.version = 2;
    subject.revision = 2;
    s.db.append(&subject, "edited")?;
    assert_eq!(s.outcome(&job, result(), true)?.status.name(), "superseded");
    subject.content = "y".repeat(10000);
    subject.revision = 3;
    s.db.append(&subject, "edited")?;
    let tx = s.db.transaction()?;
    tx.execute("DELETE FROM attachments", [])?;
    tx.commit()?;
    assert!(s.outcome(&job, result(), false).is_err());
    Ok(())
}

#[test]
fn scratch_follows_only_material_input_changes() -> Result<()> {
    let project = tempfile::tempdir()?;
    let ws = Workspace::open(project.path(), true)?;
    let s = ws.shared.lock();
    let mut data = sample("note");
    s.db.append(&data, "write")?;
    let mut program = sample("experiment");
    program.id = "scratch-program".into();
    program.links.push(crate::Link {
        id: data.id.clone(),
        rel: "input".into(),
        revision: data.revision,
        version: data.version,
    });
    let req = json!({"scratch":true,"language":"shell","source":"echo ignored"});
    let (id, _) = ws.enqueue(&s, &program, "", "agent", &req)?;
    let job = s.db.job(&id, false)?;
    let result = || Ok(WorkerResult::terminal(Outcome::Finished, None));

    data.revision += 1;
    data.title = "A new label".into();
    s.db.append(&data, "edit")?;
    s.withdraw("root", "@2", &[])?;
    assert_eq!(s.db.job(&id, false)?.status.name(), "queued");
    assert_eq!(s.outcome(&job, result(), false)?.status.name(), "finished");

    data.revision += 1;
    data.version = data.revision;
    data.content = "New input".into();
    s.db.append(&data, "edit")?;
    assert_eq!(
        s.outcome(&job, result(), false)?.status.name(),
        "superseded"
    );
    s.withdraw("root", &data.id, &[])?;
    assert_eq!(s.db.job(&id, false)?.status.name(), "superseded");
    Ok(())
}

#[test]
fn scoped_edits_withdraw_only_affected_work_and_respect_rollback() -> Result<()> {
    let project = tempfile::tempdir()?;
    let ws = Workspace::open(project.path(), true)?;
    let mut s = ws.shared.lock();
    // Hold the scheduler lock and explicitly claim one job in each branch.
    let submit = |root: &str, id: &str, input: Option<&str>| {
        let mut program = sample("program");
        program.root = root.into();
        program.id = id.into();
        if let Some(input) = input {
            program.links.push(crate::Link {
                id: input.into(),
                rel: "input".into(),
                revision: 1,
                version: 1,
            });
        }
        let req = json!({"scratch":input.is_some(),"language":"shell","source":"echo test"});
        ws.enqueue(&s, &program, "", "agent", &req)
            .map(|(id, _)| id)
    };
    let active = submit("root", "scratch-a", Some("@2"))?;
    let unrelated = submit("root", "@3", None)?;
    let changed = submit("root", "@1", None)?;
    let stale = submit("root", "@2", None)?;
    let dependent = submit("root", "scratch-b", Some("@1"))?;
    let independent = submit("root", "scratch-c", Some("@3"))?;
    let different_root = submit("other", "@1", None)?;
    for id in [&active, &unrelated] {
        let (job, _) = s.db.pick(Lane::Program)?.unwrap();
        assert_eq!(job.id, id.as_str());
        s.running
            .insert(id.clone(), Arc::new(AtomicBool::new(false)));
    }
    let tx = s.db.transaction()?;
    let flags = s.withdraw("root", "@1", &["@2".into()])?;
    assert_eq!(flags.len(), 1);
    assert!(Arc::ptr_eq(&flags[0], &s.running[&active]));
    assert!(s.running.values().all(|flag| !flag.load(Ordering::Acquire)));
    for id in [&changed, &stale, &dependent] {
        assert_eq!(s.db.job(id, false)?.status.name(), "superseded");
    }
    for id in [&independent, &different_root] {
        assert_eq!(s.db.job(id, false)?.status.name(), "queued");
    }
    tx.rollback()?;
    assert_eq!(s.db.pending_jobs(None)?.len(), 7);
    for id in [active, unrelated] {
        s.running.remove(&id);
        let mut job = s.db.job(&id, false)?;
        s.db.finish_fixture(&mut job, &json!({"status":"cancelled"}))?;
    }
    s.db.cancel_queued()?;
    Ok(())
}

#[test]
fn scratch_checks_never_seal_the_objective_and_compare_like_targets_only() -> Result<()> {
    let project = tempfile::tempdir()?;
    let ws = Workspace::open(project.path(), true)?;
    let s = ws.shared.lock();
    let mut root = sample("problem");
    root.id = root.root.clone();
    root.statement_mut().formal = "True".into();
    s.db.append(&root, "start")?;
    let mut proof = sample("proof");
    proof.id = "scratch-proof".into();
    proof.links.push(crate::Link {
        id: root.id.clone(),
        rel: "proves".into(),
        revision: root.revision,
        version: root.version,
    });
    let mut req = json!({"scratch":true,"target":"True","draft":"trivial","mode":"check"});
    let enqueue =
        |r: &Record, env: &str, q: &Value| ws.enqueue(&s, r, env, "agent", q).map(|(id, _)| id);
    let first = enqueue(&proof, "env", &req)?;
    let mut job = s.db.job(&first, false)?;
    assert!(job.objective_version.is_none());
    s.db.claim_for_test(&mut job)?;
    s.db.finish_fixture(&mut job, &json!({"status":"checked","environment":"env"}))?;
    assert!(!s.db.sealed(&root)?);
    assert_eq!(s.db.events("root", None, 10)?.len(), 1);
    assert!(s.db.latest(&proof)?.is_none());

    req["compareTo"] = json!(first);
    req["draft"] = json!("exact True.intro");
    assert!(enqueue(&proof, "changed", &req).is_err());
    let mut other = proof.clone();
    other.links[0].revision += 1;
    assert!(enqueue(&other, "env", &req).is_err());
    let mut conditional = proof.clone();
    conditional.links.push(crate::Link {
        id: "@2".into(),
        rel: "requires".into(),
        revision: 1,
        version: 1,
    });
    assert!(enqueue(&conditional, "env", &req).is_err());
    let mut changed = req.clone();
    changed["target"] = json!("(True) → True");
    assert!(enqueue(&proof, "env", &changed).is_err());
    let mut helpers = req.clone();
    helpers["helpers"] = json!([{"id":"@2","revision":1,"content":"def h := True"}]);
    assert!(enqueue(&proof, "env", &helpers).is_err());
    let second = enqueue(&proof, "env", &req)?;
    assert_ne!(first, second);
    req["compareTo"] = json!(second);
    assert!(enqueue(&proof, "env", &req).is_err());
    s.db.cancel_queued()?;
    Ok(())
}

#[test]
fn lost_worker_receipts_reconcile_without_rerunning_the_program() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ws = Workspace::open(dir.path(), true)?;
    let id = {
        let s = ws.shared.lock();
        let (id, _) = ws.enqueue(
            &s,
            &sample("program"),
            "",
            "test",
            &json!({"language":"shell","source":"echo unexpected > launched"}),
        )?;
        let (mut j, _) = s.db.pick(Lane::Program)?.unwrap();
        // Simulate a storage outage for both the payload and fallback receipt.
        let tx = s.db.transaction()?;
        tx.execute_batch("CREATE TEMP TRIGGER offline BEFORE UPDATE ON jobs BEGIN SELECT RAISE(FAIL,'full'); END;")?;
        assert!(
            s.finish(
                &mut j,
                WorkerResult::terminal(Outcome::Finished, None),
                Instant::now()
            )
            .is_err()
        );
        assert!(s.busy().is_err());
        tx.rollback()?;
        id
    };
    assert!(!ws.busy());
    assert_eq!(
        ws.handle(json!({"op":"job","job":id}))?["status"],
        "interrupted"
    );
    assert!(!dir.path().join("launched").exists());
    Ok(())
}

#[test]
fn direct_program_retry_recovers_an_ownerless_run_first() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ws = Workspace::open(dir.path(), true)?;
    let root = ws.handle(json!({"op":"open","objective":"Retry"}))?;
    ws.handle(json!({"op":"write","language":"python","content":"print(42)"}))?;
    let previous = {
        let s = ws.shared.lock();
        let program = s.db.record(root["root"].as_str().unwrap(), "@1", 1)?;
        let (id, _) = ws.enqueue(
            &s,
            &program,
            "",
            "agent",
            &json!({"language":"python","source":"print(42)"}),
        )?;
        s.db.pick(Lane::Program)?.unwrap();
        id
    };
    let retry = ws.handle(json!({"op":"run","id":"@1","revision":1}))?;
    assert_eq!(retry["revision"], 2);
    assert_eq!(retry["status"], "finished", "{retry}");
    // Check the stored state without polling, which would itself reconcile.
    assert_eq!(
        ws.shared.lock().db.job_summary(&previous)?.status,
        Phase::Interrupted
    );
    Ok(())
}

#[test]
fn ordinary_checks_do_not_restore_a_certificate_after_failed_replay() -> Result<()> {
    let project = tempfile::tempdir()?;
    let ws = Workspace::open(project.path(), true)?;
    let opened = ws.handle(json!({"op":"open","objective":"Replay","formal":"True"}))?;
    let root = opened["root"].as_str().unwrap();
    ws.handle(json!({"op":"write","proves":root,"lean":"trivial"}))?;
    let s = ws.shared.lock();
    let graph = Graph::new(s.db.focused(root, "@1")?);
    let proof = graph.current("@1")?;
    // Feed worker outcomes in a fixed order, under the scheduler lock. No
    // compiler is needed and this test doesn't depend on timing out a replay.
    let row = |id: &str, epoch: &str, env: &str| {
        let live = crate::model::Live {
            epoch,
            environment: &|| Ok(env),
        };
        let record = graph.get(id)?;
        graph
            .subject_row(&s.db, Some(live), record, None)?
            .render(record)
    };
    let complete = |mode: &str, success: bool| -> Result<Value> {
        let req = json!({"mode":mode,"target":"True","draft":proof.content,"name":proof.lean_name(),"objective":"proves"});
        let (id, _) = ws.enqueue(&s, proof, "env", "agent", &req)?;
        let mut job = s.db.job(&id, false)?;
        let result = if success {
            json!({"status":"checked","source":"test","environment":"env","objectiveHash":"a".repeat(64),"verification":{
                "freshReplay":mode == "certify","objectiveHash":"a".repeat(64),"kernelReplay":true, "sourceHash":crate::digest("test"), "targetHash":"target",
                "theorem":proof.lean_name(), "environment":"env"
            }})
        } else {
            json!({"status":"failed","error":"fresh replay failed"})
        };
        s.db.claim_for_test(&mut job)?;
        s.db.finish_job(&mut job, &result)?;
        row(&proof.id, &ws.shared.epoch, "env")
    };
    let objective = || row(root, &ws.shared.epoch, "env");
    assert_eq!(complete("check", true)?["certified"], false);
    assert_eq!(objective()?["status"], "open");
    assert_eq!(complete("certify", true)?["certified"], true);
    assert_eq!(objective()?["proofs"], json!(["@1"]));
    assert_eq!(complete("check", true)?["certified"], true);
    assert_eq!(objective()?["status"], "replayed");
    assert_eq!(row(root, "other", "env")?["status"], "open");
    assert_eq!(row(root, &ws.shared.epoch, "changed")?["status"], "open");
    assert_eq!(complete("certify", false)?["status"], "failed");
    let retried = complete("check", true)?;
    assert_eq!(retried["certified"], false);
    assert!(retried["check"].get("certificateJob").is_none());
    assert_eq!(objective()?["status"], "open");
    Ok(())
}
