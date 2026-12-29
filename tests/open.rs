//! Bootstrap by title, then use the stable root for collaboration.
use anyhow::Result;
use propolis::Workspace;
use serde_json::json;
use std::{sync::Barrier, thread};

#[test]
fn open_reuses_saved_work_across_restarts_and_selects_exact_titles() -> Result<()> {
    let project = tempfile::tempdir()?;
    let workspace = Workspace::open(project.path(), false)?;
    let first =
        workspace.handle(json!({"op":"open","objective":"  Odd squares  ","agent":"ada"}))?;
    assert_eq!(first["objective"], "Odd squares");
    assert_eq!(first, workspace.handle(json!({}))?);
    assert_eq!(
        workspace.handle(first["readRequest"].clone())?["agent"],
        "ada"
    );
    workspace
        .handle(json!({"op":"write","role":"handoff","area":"Parity","content":"Try mod 8."}))?;
    let other = workspace.handle(json!({"op":"open","objective":"odd squares"}))?;
    assert_ne!(other["root"], first["root"]);
    drop(workspace);

    let workspace = Workspace::open(project.path(), false)?;
    let joined = workspace.handle(json!({"op":"open","objective":"Odd squares","agent":"bob"}))?;
    assert_eq!(joined["root"], first["root"]);
    assert_eq!(joined["areas"][0]["handoff"], "@1");
    assert_eq!(joined, workspace.handle(json!({"root":first["root"]}))?);
    assert_eq!(workspace.handle(json!({"op":"open"}))?["total"], 2);
    Ok(())
}

#[test]
fn a_prose_argument_can_target_an_informal_objective() -> Result<()> {
    let project = tempfile::tempdir()?;
    let w = Workspace::open(project.path(), true)?;
    let root = w.handle(
        json!({"op":"open","objective":"Three consecutive terms sum to a multiple of three"}),
    )?;
    let mut claim = json!({"op":"write","kind":"proof","proves":root["root"],
        "content":"The sum equals three times the middle term."});
    let error = w.handle(claim.clone()).unwrap_err();
    assert!(error.to_string().contains("argument"));
    claim.as_object_mut().unwrap().remove("kind");
    claim["role"] = json!("argument");
    let record = w.handle(claim)?;
    assert_eq!(record["role"], "argument");
    assert_eq!(record["links"][0]["id"], root["root"]);
    assert_eq!(w.handle(json!({}))?["status"], "open");
    Ok(())
}

#[test]
fn ambiguous_or_invalid_names_never_create_a_root() -> Result<()> {
    let project = tempfile::tempdir()?;
    let w = Workspace::open(project.path(), true)?;
    let first = w.handle(json!({"op":"write","objective":"A"}))?;
    w.handle(json!({"op":"write","objective":" A "}))?;
    let error = w.handle(json!({"op":"open","objective":"A"})).unwrap_err();
    assert!(error.to_string().contains("list"));
    for request in [
        json!({"op":"open","objective":"  "}),
        json!({"op":"open","objective":"B","root":first["root"]}),
        json!({"op":"open","objective":"B","budget":0}),
        json!({"op":"open","objective":"B","kind":"unknown"}),
    ] {
        assert!(w.handle(request).is_err());
    }
    assert_eq!(w.handle(json!({}))?["total"], 2);
    Ok(())
}

#[test]
fn simultaneous_agents_start_a_single_investigation() -> Result<()> {
    let project = tempfile::tempdir()?;
    let workspace = Workspace::open(project.path(), false)?;
    let ready = Barrier::new(8);
    let open = || {
        ready.wait();
        workspace.handle(json!({"op":"open","objective":"Consecutive sums"}))
    };
    thread::scope(|scope| -> Result<()> {
        let agents: Vec<_> = (0..8).map(|_| scope.spawn(open)).collect();
        let responses = agents
            .into_iter()
            .map(|agent| agent.join().unwrap())
            .collect::<Result<Vec<_>>>()?;
        assert!(responses.iter().all(|handoff| handoff == &responses[0]));
        Ok(())
    })?;
    assert_eq!(
        workspace.handle(json!({"op":"events"}))?["events"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    Ok(())
}
