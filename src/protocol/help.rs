//! Agent-facing discovery and the end-to-end doctor exercise.
use super::{Op, PRIMARY, SPECS};
use crate::{Workspace, model::PRIMITIVES};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

/// Common arguments are visible up front. Ask for the operation's schema
/// before using advanced fields such as explicit dependency links.
pub fn schema() -> Value {
    let mut properties = json!({
        "op":{"type":"string","default":"context","examples":PRIMARY}
    });
    for (op, fields) in [
        (Op::Open, "objective"),
        (Op::Context, "root agent area id budget detail review"),
        (Op::Schema, "for"),
        (Op::Search, "query mathlib"),
        (
            Op::Write,
            "title kind content uses requires related inputs formal proves refutes lean revision append",
        ),
        (Op::Run, "python scratch"),
        (Op::Check, "certify compareTo"),
    ] {
        for key in fields.split_whitespace() {
            properties[key] = SPECS[&op]["properties"][key].clone();
        }
    }
    json!({
        "type":"object",
        "description":format!("Send {{}} to resume or open by title. {} Use finalize on the saved proof ID. Ask for guide or schema for examples and fields.", super::COMPLETION),
        "properties":properties,
        "additionalProperties":true
    })
}

/// The everyday workflow and examples sent by the guide operation.
pub fn guide() -> Value {
    json!({
        "operations":PRIMARY,"kinds":PRIMITIVES,
        "workflow":[
            crate::WORKSPACE_HINT,
            "With --root, resume with {}. Otherwise open by exact title and use the returned root on subsequent requests.",
            super::COMPLETION,
            "Once the claim is clear, write formal on the root using its id and revision. Compare definitions, hypotheses and quantifiers with revision 1. A proof sketch, experiment or checked lemma is partial progress.",
            "Follow team entries or send {\"op\":\"search\"} to browse saved work. Use readRequest for exact revisions. Follow pageRequest for more or restartRequest if results moved. Use eventsRequest and then nextRequest for the full change feed.",
            "Focus context on a statement ID to see dependencies, attempts and evidence. For independent review, supply the candidate id, revision and review:true. Follow the returned redacted reads for more.",
            "Use scratch:true for trial runs and checks. Programs and Lean run with your local privileges. If work is pending, follow next instead of resubmitting.",
            crate::WRITING_HINT,
            "Search with kind:proof for Lean names and signatures. Put a checked hit's pin in uses and call its name in Lean. Reserve related for background, requires for assumptions and inputs for program data.",
            "Edit with write, id and revision. Each supplied link field replaces its group. Omit unchanged groups. After changing a helper body, check or finalize the consumer directly. Propolis refreshes compatible pins and checks the chain together. Review changed statements and definitions explicitly.",
            "Save a named Lean proof with proves or refutes pointing to the root. Follow finishRequest to certify it and return the file and receipt. In memory, check with certify:true and export. An explicitly accepted revision of a different formal conjecture cannot resolve the original."
        ],
        "examples":[
            {"op":"open","objective":"Consecutive sums","formal":"∀ n : Nat, n + (n + 1) = 2 * n + 1"},
            {"op":"run","title":"Check the first twelve cases","scope":"0 through 11","python":"print(all(n+(n+1) == 2*n+1 for n in range(12)))"},
            {"op":"write","title":"Consecutive sums through n = 11","area":"Arithmetic","content":"**Tested range** $0 ≤ n ≤ 11$\n\nEvery tested sum equals $2n+1$. Try reassociating for general $n$.","uses":["@1"]},
            {"op":"context","id":"ROOT"},
            {"op":"write","proves":"ROOT","name":"consecutive_sum","related":["@2"],"lean":"intro n\nrw [Nat.two_mul, Nat.add_assoc]"},
            {"op":"finalize","id":"@3","revision":1}
        ],
        "placeholders":"This example starts in an empty project. Replace ROOT, local IDs and revisions with the values returned by Propolis."
    })
}

/// Solve a small investigation with two helpers and export the certified proof.
///
/// # Errors
///
/// Returns the request error or failed proof if any step cannot be verified.
pub fn demo(w: &Workspace) -> Result<Value> {
    // The ordinary client wait can expire during a cold compiler start.
    // The in-memory demo needs a final result before dropping its workspace.
    const WAIT_MS: u64 = crate::lean::DEFAULT_TIME + 30_000;
    let problem = w.handle(json!({
        "op":"open", "objective":"Odd squares modulo eight", "agent":"lead",
        "formal":"∀ k : Nat, (2*k+1)^2 % 8 = 1"
    }))?;
    let root = &problem["root"];
    let algebra = w.handle(json!({
        "op":"write", "agent":"algebra", "root":root, "title":"Expand the square",
        "lean":"theorem odd_expand (k : Nat) : (2*k+1)^2 = 4*(k*(k+1))+1 := by\n  simp only [Nat.pow_two]\n  grind"
    }))?;
    let parity = w.handle(json!({
        "op":"write", "root":root, "agent":"parity", "title":"Even product",
        "formal":"∀ k : Nat, k*(k+1) % 2 = 0"
    }))?;
    let proof = w.handle(json!({
        "op":"check", "root":root, "agent":"parity", "title":"Even consecutive factors",
        "name":"consecutive_even", "proves":parity["id"], "waitMs":WAIT_MS,
        "content":"intro k\nrw [Nat.mul_mod]\nby_cases h : k % 2 = 0\n· simp [h]\n· have hs : (k+1) % 2 = 0 := by omega\n  simp [hs]"
    }))?;
    ensure!(
        proof["status"] == "replayed",
        "Parity proof failed: {proof}"
    );
    let result = w.handle(json!({
        "op":"check", "root":root, "agent":"lead", "title":"Combine the two results",
        "proves":root, "uses":[algebra["id"],proof["id"]], "certify":true, "waitMs":WAIT_MS,
        "content":"intro k\nrw [odd_expand k]\nhave h := consecutive_even k\nomega"
    }))?;
    ensure!(
        result["check"]["verification"]["root"] == true,
        "Demo replay failed: {result}"
    );
    w.handle(json!({
        "op":"export", "root":root, "id":result["id"], "revision":result["revision"]
    }))
}
