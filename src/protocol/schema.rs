//! One vocabulary for discovery and validation on every transport.
use super::{ADVANCED, MAX_GRAPH_NODES, MAX_SEARCH_HITS, Op, PRIMARY, operation};
use crate::model::{PRIMITIVES, RELS};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::LazyLock};

// Saved runs and checks accept only execution options. Supplying a body
// creates a new record, never an implicit edit to a shared revision.
pub(super) fn inline_fields(op: Op) -> impl Iterator<Item = &'static str> {
    let fields = match op {
        Op::Check => {
            "formal title area modules name content lean links proves refutes uses requires related"
        }
        Op::Run => "title content language inputs links related area tag scope witness",
        _ => "",
    };
    let languages = if op == Op::Run {
        crate::experiment::LANGUAGES
    } else {
        &[]
    };
    fields.split_whitespace().chain(languages.iter().copied())
}

fn options(op: Op) -> Value {
    let (required, optional): (&[&str], &str) = match op {
        Op::Open => (
            &[],
            "objective content formal modules area kind budget since distinct",
        ),
        Op::Context => (
            &[],
            "id revision area kind budget since offset limit review pageGuard",
        ),
        Op::Search | Op::Library => (
            &[],
            "query kind area projectFiles mathlib limit offset pageGuard",
        ),
        Op::Read => (&["id"], "revision field offset limit budget job review"),
        Op::Write => (
            &[],
            "id revision title content append kind formal name language modules tag area scope links addLinks removeLinks lean proves refutes uses requires inputs related check wait waitMs timeoutMs witness",
        ),
        Op::Check => (
            &[],
            "id revision certify pin wait waitMs timeoutMs compareTo scratch",
        ),
        Op::Run => (
            &[],
            "id revision wait waitMs timeoutMs outputLimit against scratch",
        ),
        Op::Export => (&["id", "revision"], ""),
        Op::Finalize => (
            &["id"],
            "revision timeoutMs paper paperRevision format metadata",
        ),
        Op::Restore => (
            &["id", "revision", "fromRevision"],
            "check wait waitMs timeoutMs",
        ),
        Op::History => (&["id"], "limit offset pageGuard"),
        Op::Jobs => (&[], "id limit offset pageGuard"),
        Op::List => (&[], "budget limit offset pageGuard"),
        Op::Job => (&["job"], "wait waitMs budget field offset limit"),
        Op::Cancel => (&["job"], ""),
        Op::Graph => (&[], "id layer depth limit offset pageGuard"),
        Op::Events => (&[], "since waitMs limit"),
        Op::Schema => (&[], "for"),
        Op::Guide => (&[], ""),
        Op::Snapshot => (&[], "compact since pageGuard"),
    };
    let mut properties = json!({"op":{"const":op}});
    for key in required
        .iter()
        .copied()
        .chain(optional.split_whitespace())
        .chain(inline_fields(op))
        .chain(["root", "agent", "detail"])
    {
        properties[key] = property(op, key);
    }
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}

fn reference() -> Value {
    json!({
        "description":"Pass the returned {root,id,revision} pin. Local {id,revision} is also accepted. After substantive edits, material links require a revision.",
        "anyOf":[{"type":"string"}, {
            "type":"object","required":["id","revision"],"additionalProperties":false,
            "properties":{"root":{"type":"string"},"id":{"type":"string"},"revision":{"type":"integer","minimum":1}}
        }]
    })
}

fn property(op: Op, key: &str) -> Value {
    match key {
        "distinct" => {
            json!({"type":"boolean","description":"Allow creation despite a similar title. Exact titles still resume."})
        }
        "paper" => {
            json!({"type":"string","description":"Saved Markdown manuscript ID in this investigation. Use $...$ and $$...$$ math. Adds a PDF, TeX and buildable Lean project."})
        }
        "paperRevision" => json!({"type":"integer","minimum":1}),
        "format" => {
            json!({"enum":["paper","palomar"],"description":"Requires paper. Default paper. Palomar needs metadata and a supported toolchain."})
        }
        "metadata" => crate::publication::metadata_schema(),
        "id" if op == Op::Finalize => {
            json!({"type":"string","description":"Saved, unconditional Lean proof or refutation of the full original root. Include paper for the standard publication package. Omit paper for Lean and receipt only."})
        }
        "id" => {
            json!({"type":"string","description":"Use an ID returned by context or search. Follow eventsRequest to wait for new records."})
        }
        "query" if op == Op::Search => {
            json!({"type":"string","description":"Omit to browse saved records, newest first. Follow readRequest for the exact revision."})
        }
        "pageGuard" => {
            json!({"type":"string","description":"Keep this value from pageRequest. Follow restartRequest if the preceding results changed."})
        }
        "since" if op == Op::Events => {
            json!({"type":"integer","minimum":0,"description":"Exclusive event cursor. Follow nextRequest for later activity in this investigation."})
        }
        "kind" if matches!(op, Op::Search | Op::Library) => {
            json!({"type":"string","examples":PRIMITIVES,"description":"Use proof to browse Lean declarations. Use file without area to find local source files."})
        }
        "mathlib" => {
            json!({"type":"boolean","description":"Search Mathlib with a query. Omit area and use kind:file or omit kind."})
        }
        "projectFiles" => {
            json!({"type":"boolean","description":"Include local sources with a query or kind:file. Omit area and other kinds."})
        }
        "kind" => json!({"type":"string","examples":PRIMITIVES}),
        "root" => json!({"type":"string","description":"Investigation UUID"}),
        "area" => {
            json!({"type":"string","description":"Optional work area. Reuse existing names or nest with a spaced slash, e.g. Graph theory / Packing."})
        }
        "agent" => json!({"type":"string","description":"Stable author name"}),
        "objective" => {
            json!({"type":"string","description":"Create or resume by exact title"})
        }
        "title" => json!({"type":"string","description":"Specific sidebar heading"}),
        "content" if matches!(op, Op::Open | Op::Write) => {
            json!({"type":"string","description":"Document prose supports Markdown and LaTeX ($x$ inline, $$x$$ displayed). Keep source code literal."})
        }
        "formal" => {
            json!({"type":"string","description":"Lean proposition. On the root, preserve the entire original question, including assumptions and quantifiers."})
        }
        "proves" | "refutes" => {
            let mut target = reference();
            let verb = if key == "proves" { "prove" } else { "refute" };
            target["description"] = json!(format!(
                "Pin the statement this argument or proof aims to {verb}. Replaces the existing conclusion on edit. A link alone gives no verdict."
            ));
            target
        }
        "certify" => json!({"type":"boolean","description":"Replay a proof before export"}),
        "witness" => {
            json!({"description":"JSON test case for the first statement input. Include scope. Use tag counterexample only for a negative finding."})
        }
        "against" => {
            json!({"type":"integer","minimum":1,"description":"Replay a saved witness against this revision of the original statement"})
        }
        "field" if op == Op::Job => json!({"type":"string","enum":["source","output","stderr"]}),
        "field" => {
            json!({"type":"string","enum":["content","formal","source","output","stderr"]})
        }
        "links" | "addLinks" | "removeLinks" => {
            json!({"type":"array","items":{
                "type":"object","required":["id","rel"],"additionalProperties":false,
                "properties":{
                    "root":{"type":"string"}, "id":{"type":"string"}, "rel":{"enum":RELS},
                    "revision":{"type":"integer","minimum":1},
                    "version":{"type":"integer","minimum":1},
                    "title":{"type":"string"}, "status":{"type":"string"},
                    "stale":{"type":"boolean"}, "changed":{"type":"boolean"},
                    "pinned":{"type":"boolean"}
                }
            }})
        }
        "language" => {
            json!({"enum":std::iter::once("lean").chain(crate::experiment::LANGUAGES.iter().copied()).collect::<Vec<_>>()})
        }
        "layer" => json!({"enum":["proof","research","provenance","all"]}),
        "modules" => json!({"type":"array","items":{"type":"string"}}),
        "uses" | "requires" | "inputs" | "related" => {
            let description = match key {
                "uses" => {
                    "In prose, cite evidence. In Lean, supply definitions or proof pins from search. Check or finalize a consumer to refresh compatible helper bodies."
                }
                "requires" => {
                    "Statements assumed by an argument or proof. A Lean proof with assumptions establishes an implication."
                }
                "inputs" => {
                    "Ordered records sent to a program on stdin. Also accepted as an alias for uses in prose."
                }
                _ => "Background references only. Changes do not mark this work stale.",
            };
            json!({"type":"array","description":format!("{description} On edit, replace this list. Omit to keep it or send [] to clear."),"items":reference()})
        }
        "limit" if matches!(op, Op::Search | Op::Library) => {
            json!({"type":"integer","minimum":1,"maximum":MAX_SEARCH_HITS})
        }
        "limit" if op == Op::Graph => {
            json!({"type":"integer","minimum":1,"maximum":MAX_GRAPH_NODES})
        }
        "revision" | "fromRevision" | "limit" => json!({"type":"integer","minimum":1}),
        "budget" => json!({"type":"integer","minimum":1024,"maximum":131072}),
        "outputLimit" => {
            json!({"type":"integer","minimum":1,"maximum":crate::experiment::MAX_OUTPUT})
        }
        "timeoutMs" => {
            json!({"type":"integer","minimum":1,"maximum":if op==Op::Run{crate::experiment::MAX_TIME}else{crate::lean::MAX_TIME}})
        }
        "depth" => json!({"type":"integer","minimum":1,"maximum":8}),
        "offset" if op == Op::Context => {
            json!({"type":"integer","minimum":0,"description":"With id, page downstream records breadth first, starting at zero. Follow pageRequest."})
        }
        "offset" | "waitMs" | "since" => json!({"type":"integer","minimum":0}),
        "check" | "pin" | "wait" | "detail" | "compact" | "review" | "scratch" => {
            json!({"type":"boolean"})
        }
        _ => json!({"type":"string"}),
    }
}

pub(super) static SPECS: LazyLock<HashMap<Op, Value>> = LazyLock::new(|| {
    PRIMARY
        .iter()
        .chain(ADVANCED)
        .map(|&op| (op, options(op)))
        .collect()
});

pub(crate) fn describe(q: &Value) -> Result<Value> {
    if let Some(name) = q.get("for") {
        return Ok(SPECS[&operation(name)?].clone());
    }
    Ok(json!({
        "operations":PRIMARY, "advanced":ADVANCED, "kinds":PRIMITIVES, "links":RELS,
        "next":{"op":"schema","for":"write"}
    }))
}

// The same schema keywords cover the request, arrays and link objects.
pub(super) fn validate(value: &Value, spec: &Value, path: &str) -> Result<()> {
    if let Some(choices) = spec["anyOf"].as_array() {
        ensure!(
            choices.iter().any(|s| validate(value, s, path).is_ok()),
            "Expected an ID or {{root,id,revision}} pin for {path}"
        );
        return Ok(());
    }
    if let Some(valid) = spec["enum"].as_array() {
        ensure!(
            valid.contains(value),
            "Invalid {path}. Choose from {}",
            spec["enum"]
        );
        return Ok(());
    }
    if let Some(expected) = spec.get("const") {
        ensure!(value == expected, "Expected {path} to be {expected}");
        return Ok(());
    }
    match spec["type"].as_str() {
        Some("object") => {
            let object = value
                .as_object()
                .with_context(|| format!("Expected one JSON object for {path}"))?;
            for (key, field) in object {
                let property = spec["properties"]
                    .get(key)
                    .with_context(|| match (path, key.as_str()) {
                        ("run", "uses") => "Pass ordered program data in inputs".into(),
                        ("run", "source") => "Supply program text in a language field such as python, or use language and content together".into(),
                        _ => format!("Unexpected field {key:.64} on {path}"),
                    })?;
                validate(field, property, key)?;
            }
            if let Some(names) = spec["required"].as_array() {
                for name in names {
                    let key = name.as_str().context("Invalid required field in schema")?;
                    ensure!(object.contains_key(key), "Provide {key} for {path}");
                }
            }
        }
        Some("array") => {
            for item in value
                .as_array()
                .with_context(|| format!("Expected an array for {path}"))?
            {
                validate(item, &spec["items"], path)?;
            }
        }
        Some("integer") => {
            let min = spec["minimum"].as_i64().unwrap_or(0);
            let max = spec["maximum"].as_i64().unwrap_or(i64::MAX);
            ensure!(
                value.as_i64().is_some_and(|n| (min..=max).contains(&n)),
                "Invalid {path}. Expected an integer in {min}..={max}"
            );
        }
        Some("boolean") => ensure!(value.is_boolean(), "Expected a boolean for {path}"),
        Some("string") => ensure!(value.is_string(), "Expected text for {path}"),
        None if path == "witness" => ensure!(!value.is_null(), "Provide a concrete witness"),
        _ => anyhow::bail!("Unrecognized schema for {path}"),
    }
    Ok(())
}
