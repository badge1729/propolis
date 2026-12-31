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
        (Op::Open, "objective distinct"),
        (
            Op::Context,
            "root agent area id budget detail review offset limit pageGuard",
        ),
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
        "x-propolis-workspace-schema":crate::store::SCHEMA_VERSION,
        "description":"Send {} to resume. Use guide for examples or schema for operation fields.",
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
            "Run propolis agent \"Question\" --project DIR or resume with --root UUID and send {}. Keep the stream open. Use --distinct only for a different problem.",
            "Use trusted projects. Lean and programs run with your privileges. Run propolis setup lean --project DIR if needed.",
            "Find work with search or context. Follow readRequest, pageRequest and next. Use scratch:true for trial checks and runs.",
            crate::WRITING_HINT,
            "Edit with write, id and revision. Send changed fields only. Each link field replaces its group. Use pins for dependencies, related for background, requires for assumptions and inputs for program data.",
            "Match formal to the original definitions, assumptions and quantifiers. Keep variants separate. Search kind:proof for helpers, include their pins in uses and call them by name. After tactic edits, recheck the dependent proof directly.",
            "Save a named Lean proof targeting the root with proves or refutes. Discharge all premises.",
            super::COMPLETION,
            "In memory, certify and export. For Palomar, confirm licensing and attribution, check doctor before starting (tested Lean 4.36.0) and report Comparator status."
        ],
        "examples":[
            {"op":"open","objective":"Consecutive sums","formal":"∀ n : Nat, n + (n + 1) = 2 * n + 1"},
            {"op":"run","title":"Check the first twelve cases","scope":"0 through 11","python":"print(all(n+(n+1) == 2*n+1 for n in range(12)))"},
            {"op":"write","title":"Consecutive sums through n = 11","area":"Arithmetic","content":"**Tested range** $0 ≤ n ≤ 11$\n\nEvery tested sum equals $2n+1$. Try reassociating for general $n$.","uses":["@1"]},
            {"op":"context","id":"ROOT"},
            {"op":"write","proves":"ROOT","name":"consecutive_sum","related":["@2"],"lean":"intro n\nrw [Nat.two_mul, Nat.add_assoc]"},
            {"op":"write","title":"Sum of consecutive natural numbers","content":"For every natural number $n$, the sum of $n$ and its successor is $2n+1$.\n\n**Proof.** Associativity gives $n+(n+1)=(n+n)+1$. Since $n+n=2n$, this proves the claim."},
            {"op":"finalize","id":"@3","revision":1,"paper":"@4"}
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
    const WAIT_MS: u64 = 3 * crate::lean::DEFAULT_TIME + 30_000;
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
