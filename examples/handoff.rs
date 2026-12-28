//! A reproducible handoff exercise. Each phase uses a separate service
//! lifetime. The successor receives no in-memory handles from the first run.
use anyhow::{Context, Result, ensure};
use propolis::Workspace;
use serde_json::{Value, json};
use std::{path::Path, time::Instant};

fn investigate(project: &Path) -> Result<()> {
    let w = Workspace::open(project, false)?;
    let problem = w.handle(json!({
        "op":"write", "agent":"planner", "objective":"Sum of consecutive naturals",
        "formal":"∀ n : Nat, n + (n + 1) = 2 * n + 1"
    }))?;
    let run = w.handle(json!({
        "op":"run","agent":"lab","title":"First twelve sums",
        "python":"print([n+(n+1) for n in range(12)])"
    }))?;
    ensure!(
        run["status"] == "finished",
        "Python experiment failed: {run}"
    );
    w.handle(json!({
        "op":"write","role":"observation","tag":"counterexample","agent":"lab",
        "title":"The sums are not all prime", "scope":"n = 4", "content":"4 + 5 = 9.",
        "inputs":[run["id"]]
    }))?;
    let lemma = w.handle(json!({
        "op":"write","agent":"algebra","title":"Doubling as addition",
        "lean":"theorem double_add (n : Nat) : 2 * n = n + n := by rw [Nat.two_mul]"
    }))?;
    let attempt = w.handle(json!({
        "op":"check","agent":"algebra","title":"Regroup consecutive terms",
        "proves":problem["id"],"uses":[lemma["id"]],
        "content":"intro n\nrw [double_add]"
    }))?;
    ensure!(
        attempt["status"] != "replayed" && attempt["status"] != "failed",
        "Unexpected draft state: {attempt}"
    );
    w.handle(json!({
        "op":"write","role":"handoff","agent":"algebra","title":"Remaining step",
        "content":"Finish by associativity, oriented from right to left.",
        "links":[{"rel":"addresses","id":attempt["id"]}]
    }))?;
    Ok(())
}

fn resume(project: &Path) -> Result<Value> {
    let start = Instant::now();
    let w = Workspace::open(project, false)?;
    let context = w.handle(json!({"agent":"successor","budget":4096}))?;
    let chars = context.to_string().chars().count();
    let handoff_ms = start.elapsed().as_millis();
    ensure!(chars <= 4096 && context["status"] == "open");
    ensure!(context["negativeFindings"][0]["scope"] == "n = 4");
    let pin = &context["handoffs"][0]["links"][0];
    let id = pin["id"].as_str().context("Missing handoff target")?;
    let draft = w.handle(json!({"op":"read","id":id}))?;
    ensure!(draft["kind"] == "proof" && draft["revision"] == pin["revision"]);
    let proof = w.handle(json!({
        "op":"edit","agent":"successor","id":id,"revision":draft["revision"],
        "append":"exact (Nat.add_assoc n n 1).symm","check":true
    }))?;
    ensure!(
        proof["status"] == "replayed",
        "Continuation failed: {proof}"
    );
    let checked = w.handle(json!({
        "op":"check","certify":true,"agent":"reviewer","id":id,"revision":proof["revision"]
    }))?;
    ensure!(
        checked["check"]["verification"]["root"] == true,
        "Certification failed: {checked}"
    );
    let export = w.handle(json!({"op":"export","id":id,"revision":proof["revision"]}))?;
    Ok(json!({
        "handoffCharacters":chars,"handoffMs":handoff_ms,"resumeThroughExportMs":start.elapsed().as_millis(),
        "preservedCounterexample":true,"proof":id,"revision":proof["revision"],
        "verification":export["verification"],"source":export["source"]
    }))
}

fn main() -> Result<()> {
    let project = tempfile::tempdir()?;
    investigate(project.path())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&resume(project.path())?)?
    );
    Ok(())
}
