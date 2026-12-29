use super::*;

fn sample(kind: &str) -> Record {
    Record {
        id: "@1".into(),
        root: "root".into(),
        kind: kind.into(),
        version: 1,
        revision: 1,
        ..Default::default()
    }
}

#[test]
fn queued_checks_coalesce_only_for_identical_requests() -> Result<()> {
    let project = tempfile::tempdir()?;
    let ws = Workspace::open(project.path(), true)?;
    let s = ws.shared.lock();
    let r = sample("definition");
    let mut req = json!({"mode":"development", "source":"def x := 3", "timeoutMs":1000});
    // Hold the scheduler lock to make the concurrent submissions deterministic.
    let tx = s.db.transaction()?;
    let id = ws.enqueue(&s.db, &r, "env", "alice", &req)?;
    assert_eq!(ws.enqueue(&s.db, &r, "env", "bob", &req)?, id);
    assert!(ws.enqueue(&s.db, &r, "changed", "bob", &req).is_err());
    req["timeoutMs"] = json!(5000);
    assert!(ws.enqueue(&s.db, &r, "env", "bob", &req).is_err());
    tx.rollback()?;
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
        let id = ws.enqueue(&s.db, &r, "", "agent", &request)?;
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
    let job = ws.wait(&id, Some(5000), false)?;
    assert_eq!(job["status"], "failed", "{job}");
    assert!(
        job["result"]["error"]
            .as_str()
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
    let job = json!({"root":"root","subject":"@1","version":1,"lane":"program"});
    let result = || Ok(json!({"status":"finished"}));
    assert_eq!(s.outcome(&job, result(), false)?["status"], "finished");
    assert_eq!(s.outcome(&job, result(), true)?["status"], "cancelled");
    subject.version = 2;
    subject.revision = 2;
    s.db.append(&subject, "edited")?;
    assert_eq!(s.outcome(&job, result(), true)?["status"], "superseded");
    subject.content = "y".repeat(10000);
    subject.revision = 3;
    s.db.append(&subject, "edited")?;
    let tx = s.db.transaction()?;
    tx.execute("DELETE FROM attachments", [])?;
    tx.commit()?;
    assert!(s.outcome(&job, result(), false).is_err());
    Ok(())
}
