//! Agent-facing discovery and the end-to-end doctor exercise.
use super::{Op, PRIMARY, SPECS};
use crate::{Workspace, model::PRIMITIVES};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

/// The MCP entry point stays short. The runtime validates additional options
/// using the same per-operation definitions exposed through op=schema.
pub fn schema() -> Value {
    let write = &SPECS[&Op::Write]["properties"];
    json!({
        "type":"object",
        "description":"Send {} to resume. Share a root and area, use a distinct agent and give each record a short title. Use guide for examples or schema for more options. Trusted local code only.",
        "properties":{
            "op":{"type":"string","examples":PRIMARY,"default":"context","description":"context, search, read, write, edit, run, check or export"},
            "root":{"type":"string","description":"Investigation ID when several are open"},
            "id":{"type":"string","description":"Record ID, e.g. @1"},
            "revision":{"type":"integer","minimum":1,"description":"Current revision for edits or execution of saved records"},
            "query":{"type":"string"},"budget":SPECS[&Op::Read]["properties"]["budget"],
            "detail":{"type":"boolean","description":"Return the full record"},
            "objective":{"type":"string","description":"Start another investigation with this title"},
            "agent":write["agent"],"area":write["area"],"title":write["title"],
            "role":write["role"],"related":write["related"],"inputs":write["inputs"],
            "links":write["links"],"content":{"type":"string"},
            "kind":{"type":"string","examples":PRIMITIVES,"description":"Defaults to document, inferred from content fields"},
            "formal":{"type":"string","description":"Lean proposition"},"proves":{"type":"string","description":"ID of target statement"},
            "python":{"type":"string","description":"Program to run and save in one step"},
            "lean":{"type":"string","description":"Lean declarations to save or check"},
            "append":{"type":"string"},"certify":{"type":"boolean","description":"Use on check for fresh verification before export"}
        },
        "additionalProperties":true
    })
}

/// The everyday workflow and examples sent by the guide operation.
pub fn guide() -> Value {
    json!({
        "operations":PRIMARY,"kinds":PRIMITIVES,
        "workflow":[
            "Send {} for a handoff. Share one root per conjecture. Set a stable agent name per contributor. Use write with objective only for a new investigation.",
            "Check areas before starting. Reuse a short area for each line of inquiry and give every record a descriptive title. Open its contextRequest to see the work already done.",
            "Start an approach. Link related work to it. Use inputs for evidence that should go stale on change. Keep a handoff updated with the finding, obstacle and next step.",
            "Write with content for prose, formal for a statement, or proves/refutes and content for a proof. Roles, tags and scope are optional.",
            "Edit by ID and current revision. Use addLinks and removeLinks to preserve unrelated dependencies. Read with detail:true for the full record.",
            "Run trusted programs only. Inputs and results are saved. Lean and programs have local privileges.",
            "Check a statement to validate its type. A checked proof of the objective locks the target. Use certify:true on a proof check before export. Inspect direction, root and assumptions.",
            "Send {\"op\":\"schema\",\"for\":\"write\"} to see write options. Send {\"op\":\"schema\"} to discover advanced operations.",
            "The examples assume a new investigation. Replace ROOT with the returned UUID. Use the actual record IDs, revisions and observed results."
        ],
        "examples":[
            {"op":"write","agent":"lead","objective":"Sum of consecutive naturals","formal":"∀ n : Nat, n + (n + 1) = 2 * n + 1"},
            {"op":"write","root":"ROOT","agent":"lead","area":"Pairing","role":"approach","title":"Regroup the two copies of n","content":"Compare n + (n + 1) with 2n + 1.","related":["ROOT"]},
            {"op":"run","root":"ROOT","agent":"lab","area":"Pairing","title":"Compare the first twelve sums","related":["@1"],"python":"print(all(n+(n+1) == 2*n+1 for n in range(12)))"},
            {"op":"write","root":"ROOT","agent":"lab","role":"observation","title":"All twelve sums agree","inputs":["@2"],"scope":"0 ≤ n < 12","content":"The finite check returned True."},
            {"op":"write","root":"ROOT","agent":"lab","area":"Pairing","role":"handoff","title":"Prove the general identity","related":["@1","@3"],"content":"The sample agrees. The general case remains open. Expand 2*n, then reassociate."},
            {"op":"context","root":"ROOT","area":"Pairing"},
            {"op":"check","root":"ROOT","agent":"algebra","area":"Pairing","title":"Expand and reassociate","proves":"ROOT","related":["@1"],"content":"intro n\nrw [Nat.two_mul, Nat.add_assoc]","certify":true},
            {"op":"export","root":"ROOT","id":"@5","revision":1},
            {"op":"edit","root":"ROOT","agent":"algebra","id":"@4","revision":1,"title":"Review the proof of the general identity","content":"The argument is in @5. Verify its target and assumptions before reuse.","related":["@5"]}
        ]
    })
}

/// Solve a small investigation with two helpers and export the certified proof.
///
/// # Errors
///
/// Returns the request error or failed proof if any step cannot be verified.
pub fn demo(w: &Workspace) -> Result<Value> {
    let problem = w.handle(json!({
        "op":"write", "objective":"Odd squares modulo eight", "agent":"lead",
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
        "name":"consecutive_even", "proves":parity["id"],
        "content":"intro k\nrw [Nat.mul_mod]\nby_cases h : k % 2 = 0\n· simp [h]\n· have hs : (k+1) % 2 = 0 := by omega\n  simp [hs]"
    }))?;
    ensure!(
        proof["status"] == "replayed",
        "Parity proof failed: {proof}"
    );
    let result = w.handle(json!({
        "op":"check", "root":root, "agent":"lead", "title":"Combine the two results",
        "proves":root, "uses":[algebra["id"],proof["id"]], "certify":true,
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
