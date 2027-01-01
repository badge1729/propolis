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
    workspace.handle(json!({"op":"write","area":"Parity","content":"Try mod 8."}))?;
    let conflict = workspace
        .handle(json!({"op":"open","objective":"odd squares"}))
        .unwrap_err();
    assert!(
        conflict
            .to_string()
            .contains(first["root"].as_str().unwrap())
    );
    assert_eq!(workspace.handle(json!({"op":"list"}))?["total"], 1);
    let other = workspace.handle(json!({"op":"open","objective":"odd squares","distinct":true}))?;
    assert_ne!(other["root"], first["root"]);
    drop(workspace);

    let workspace = Workspace::open(project.path(), false)?;
    let joined = workspace.handle(json!({"op":"open","objective":"Odd squares","agent":"bob"}))?;
    assert_eq!(joined["root"], first["root"]);
    assert_eq!(joined["areas"][0]["area"], "Parity");
    assert_eq!(joined["areas"][0]["records"], 1);
    assert_eq!(joined["notes"][0]["id"], "@1");
    assert_eq!(joined["notes"][0]["content"], "Try mod 8.");
    assert_eq!(joined, workspace.handle(json!({"root":first["root"]}))?);
    assert_eq!(workspace.handle(json!({"op":"open"}))?["total"], 2);
    Ok(())
}

#[test]
fn reopening_cannot_silently_change_the_question() -> Result<()> {
    let project = tempfile::tempdir()?;
    let w = Workspace::open(project.path(), true)?;
    let seed = json!({"op":"open","objective":"Identity","formal":"∀ n : Nat, n = n","content":"For natural numbers."});
    let created = w.handle(seed.clone())?;
    assert_eq!(w.handle(seed.clone())?, created);
    assert_eq!(created["target"], seed["formal"]);
    assert_eq!(created["revision"], 1);
    for (key, proposed) in [
        ("formal", json!("False")),
        ("content", json!("Integers.")),
        ("modules", json!(["Std"])),
    ] {
        let mut changed = seed.clone();
        changed[key] = proposed;
        changed["distinct"] = json!(true);
        assert!(w.handle(changed).is_err());
    }
    assert_eq!(
        w.handle(json!({"op":"open","objective":"Identity"}))?,
        created
    );
    assert_eq!(
        w.handle(json!({"op":"events"}))?["events"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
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
    let record = w.handle(claim)?;
    assert_eq!(record["kind"], "document");
    assert!(record.get("role").is_none());
    assert_eq!(record["links"][0]["id"], root["root"]);
    assert_eq!(w.handle(json!({}))?["status"], "open");
    Ok(())
}

#[test]
fn ambiguous_or_invalid_names_never_create_a_root() -> Result<()> {
    let project = tempfile::tempdir()?;
    let w = Workspace::open(project.path(), true)?;
    let first = w.handle(json!({"op":"open","objective":"A"}))?;
    let reopened = w.handle(json!({"op":"write","objective":" A "}))?;
    assert_eq!(first["root"], reopened["root"]);
    assert_eq!(
        w.handle(json!({"op":"events"}))?["events"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    for request in [
        json!({"op":"open","objective":"  "}),
        json!({"op":"open","objective":"B","root":first["root"]}),
        json!({"op":"open","objective":"B","budget":0}),
        json!({"op":"open","objective":"B","kind":"unknown"}),
    ] {
        assert!(w.handle(request).is_err());
    }
    assert_eq!(w.handle(json!({"op":"list"}))?["total"], 1);

    // Renaming another objective can still make an old workspace ambiguous.
    let other = w.handle(json!({"op":"open","objective":"B"}))?;
    w.handle(
        json!({"op":"write","root":other["root"],"id":other["root"],"revision":1,"title":"A"}),
    )?;
    let error = w.handle(json!({"op":"open","objective":"A"})).unwrap_err();
    assert!(error.to_string().contains("list"));
    assert_eq!(w.handle(json!({}))?["total"], 2);
    for request in [
        json!({"op":"context","id":"@1","offset":1}),
        json!({"op":"context","area":"Geometry"}),
        json!({"op":"context","kind":"proof"}),
        json!({"op":"context","since":1}),
    ] {
        assert!(w.handle(request).unwrap_err().to_string().contains("root"));
    }
    Ok(())
}

#[test]
fn a_claim_stored_in_the_title_invalidates_dependents_when_rewritten() -> Result<()> {
    let project = tempfile::tempdir()?;
    let w = Workspace::open(project.path(), true)?;
    let original = "Every odd square equals 1 modulo 8";
    let root = w.handle(json!({"op":"open","objective":original}))?["root"].clone();
    w.handle(json!({"op":"write","content":"Use parity","proves":root}))?;
    w.handle(json!({"op":"write","content":"Dependent note","inputs":["@1"]}))?;
    let edit = w.handle(
        json!({"op":"write","id":root,"revision":1,"title":"Every even square equals 1 modulo 8"}),
    )?;
    assert_eq!(edit["version"], 2);
    assert_eq!(edit["invalidated"], json!(["@1", "@2"]));
    let context = w.handle(json!({}))?;
    assert_eq!(
        w.handle(context["originalRequest"].clone())?["title"],
        original
    );

    w.handle(json!({"op":"write","content":"Claim A","formal":"  "}))?;
    w.handle(json!({"op":"write","content":"Depends on A","inputs":["@3"]}))?;
    let changed = w.handle(json!({"op":"write","id":"@3","revision":1,"content":"Claim B"}))?;
    assert_eq!(changed["invalidated"], json!(["@4"]));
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
        assert!(responses.iter().all(|response| response == &responses[0]));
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
