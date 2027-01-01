//! Resume a real investigation after closing the workspace. The only shared
//! state is the project on disk and the question we want to answer.
use anyhow::{Context, Result, ensure};
use propolis::Workspace;
use serde_json::{Value, json};
use std::{path::Path, time::Instant};

const QUESTION: &str = "Sum of consecutive naturals";
const TARGET: &str = "∀ n : Nat, n + (n + 1) = 2 * n + 1";
const TIMEOUT_MS: u64 = 180_000;
const WAIT_MS: u64 = TIMEOUT_MS + 30_000;

fn investigate(project: &Path) -> Result<()> {
    let w = Workspace::open(project, false)?;
    let problem = w.handle(json!({"op":"open","objective":QUESTION,"formal":TARGET}))?;
    let root = &problem["root"];
    let claim = w.handle(json!({
        "op":"write","root":root,"agent":"lab","kind":"statement",
        "title":"No sum has a proper divisor",
        "formal":"∀ n d : Nat, 1 < d → d < n + (n + 1) → ¬ (d ∣ n + (n + 1))"
    }))?;
    let test = r#"import json, sys
case = json.load(sys.stdin)[0]['witness']
n, d = case['n'], case['divisor']
total = n + (n + 1)
assert 1 < d < total and total % d == 0
print(f'{d} divides {total}')"#;
    let run = w.handle(json!({
        "op":"run","root":root,"agent":"lab","title":"Test a proper divisor",
        "inputs":[claim["id"]],"tag":"counterexample","scope":"n = 4","witness":{"n":4,"divisor":3},
        "python":test,"timeoutMs":TIMEOUT_MS,"waitMs":WAIT_MS,"detail":true
    }))?;
    ensure!(
        run["status"] == "finished"
            && run["result"]["output"].as_str().map(str::trim) == Some("3 divides 9"),
        "Experiment failed: {run}"
    );
    let lemma = w.handle(json!({
        "op":"write","root":root,"agent":"algebra","kind":"definition","title":"Doubling as addition",
        "lean":"theorem double_add (n : Nat) : 2 * n = n + n := by rw [Nat.two_mul]"
    }))?;
    let attempt = w.handle(json!({
        "op":"check","root":root,"agent":"algebra","title":"Regroup consecutive terms",
        "proves":root,"uses":[lemma["id"]],"content":"intro n\nrw [double_add]",
        "timeoutMs":TIMEOUT_MS,"waitMs":WAIT_MS
    }))?;
    ensure!(
        attempt["status"] == "open",
        "Expected an open goal: {attempt}"
    );
    Ok(())
}

fn resume(project: &Path) -> Result<Value> {
    let start = Instant::now();
    let w = Workspace::open(project, false)?;
    let context = w.handle(json!({"op":"open","objective":QUESTION,"budget":4096}))?;
    let chars = context.to_string().chars().count();
    let resume_ms = start.elapsed().as_millis();
    ensure!(chars <= 4096 && context["status"] == "open");
    ensure!(context["negativeFindings"][0]["scope"] == "n = 4");

    let root = &context["root"];
    let pin = &context["alternatives"][0];
    let id = pin["id"].as_str().context("Expected a proof attempt")?;
    let draft = w.handle(pin["readRequest"].clone())?;
    ensure!(draft["kind"] == "proof" && draft["revision"] == pin["revision"]);
    let review = w.handle(json!({"op":"context","root":root,"id":id,"review":true}))?;
    ensure!(
        review["review"] == true
            && review["focus"]["revision"] == draft["revision"]
            && review["focus"]["content"] == draft["content"]
            && review["focus"]["agent"].is_null()
            && review["inputs"][0]["kind"] == "definition",
        "Incomplete independent review: {review}"
    );
    let proof = w.handle(json!({
        "op":"write","root":root,"id":id,"revision":draft["revision"],
        "append":"exact (Nat.add_assoc n n 1).symm","check":true,
        "timeoutMs":TIMEOUT_MS,"waitMs":WAIT_MS
    }))?;
    ensure!(
        proof["status"] == "replayed",
        "Continuation failed: {proof}"
    );
    let rev = &proof["revision"];
    let checked = w.handle(json!({
        "op":"check","root":root,"id":id,"revision":rev,"certify":true,
        "timeoutMs":TIMEOUT_MS,"waitMs":WAIT_MS
    }))?;
    let receipt = &checked["check"]["verification"];
    ensure!(
        receipt["root"] == true && receipt["target"] == *root && receipt["freshReplay"] == true,
        "Certification failed: {checked}"
    );
    let export = w.handle(json!({"op":"export","root":root,"id":id,"revision":rev}))?;
    Ok(json!({
        "contextCharacters":chars,"resumeMs":resume_ms,"resumeThroughExportMs":start.elapsed().as_millis(),
        "preservedCounterexample":true,"proof":id,"revision":rev,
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
