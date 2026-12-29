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
        (Op::Context, "root agent area id budget detail"),
        (Op::Schema, "for"),
        (Op::Search, "query"),
        (
            Op::Write,
            "objective title kind role content related inputs formal proves lean",
        ),
        (Op::Edit, "revision append"),
        (Op::Run, "python"),
        (Op::Check, "certify"),
    ] {
        for key in fields.split_whitespace() {
            properties[key] = SPECS[&op]["properties"][key].clone();
        }
    }
    json!({
        "type":"object",
        "description":"Send {} to resume or {\"op\":\"open\",\"objective\":\"...\"} to create or join by title. Use {\"op\":\"guide\"} for examples or {\"op\":\"schema\",\"for\":\"write\"} for all fields of an operation.",
        "properties":properties,
        "additionalProperties":true
    })
}

/// The everyday workflow and examples sent by the guide operation.
pub fn guide() -> Value {
    json!({
        "operations":PRIMARY,"kinds":PRIMITIVES,
        "workflow":[
            "Send {} to resume, or open with an objective to join by exact title. Share a root per conjecture. Follow an area's contextRequest before adding work.",
            "Use a stable agent name and a specific title. Link related work with related and dependencies with inputs. Update the area's handoff by id and revision.",
            "Run only trusted code. Programs and Lean have local privileges. Validate statements with check. Certify proofs before export and inspect the target and assumptions.",
            "For options send {\"op\":\"schema\",\"for\":\"write\"}. In this example replace ROOT, IDs and revisions with returned values. Confirm results before recording them."
        ],
        "examples":[
            {"op":"write","agent":"lead","objective":"Consecutive sums","formal":"∀ n : Nat, n + (n + 1) = 2 * n + 1"},
            {"op":"write","root":"ROOT","agent":"lead","area":"Pairing","role":"approach","title":"Group the two copies of n","content":"Expand 2*n and reassociate.","related":["ROOT"]},
            {"op":"run","root":"ROOT","agent":"lab","title":"Test twelve sums","related":["@1"],"python":"print(all(n+(n+1) == 2*n+1 for n in range(12)))"},
            {"op":"write","root":"ROOT","agent":"lab","role":"handoff","title":"Prove the identity","related":["@1"],"inputs":["@2"],"content":"The first twelve cases agree. Prove the general case by regrouping."},
            {"op":"context","root":"ROOT","area":"Pairing"},
            {"op":"check","root":"ROOT","agent":"algebra","title":"Expand and reassociate","proves":"ROOT","related":["@1"],"content":"intro n\nrw [Nat.two_mul, Nat.add_assoc]","certify":true},
            {"op":"export","root":"ROOT","id":"@4","revision":1},
            {"op":"edit","root":"ROOT","agent":"algebra","id":"@3","revision":1,"title":"Review the identity","content":"Review the target and assumptions of @4.","related":["@4"]}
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
