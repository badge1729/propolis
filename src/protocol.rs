//! Validate the wire format once, then normalize shortcuts before opening a transaction.
use crate::model::{KINDS, PRIMITIVES, RELS, primitive};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::LazyLock};

mod help;
pub use help::{demo, guide, schema};

pub(crate) const MAX_SEARCH_HITS: usize = 100;
pub(crate) const MAX_GRAPH_NODES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Op {
    Context,
    Search,
    Read,
    Write,
    Edit,
    Run,
    Check,
    Export,
    Guide,
    Schema,
    List,
    History,
    Restore,
    Graph,
    Events,
    Job,
    Jobs,
    Cancel,
    Import,
    Discharge,
    Certify,
    Library,
    Snapshot,
    Start,
    Create,
    Find,
}
const PRIMARY: &[Op] = &[
    Op::Context,
    Op::Search,
    Op::Read,
    Op::Write,
    Op::Edit,
    Op::Run,
    Op::Check,
    Op::Export,
];
const ADVANCED: &[Op] = &[
    Op::Guide,
    Op::Schema,
    Op::List,
    Op::History,
    Op::Restore,
    Op::Graph,
    Op::Events,
    Op::Job,
    Op::Jobs,
    Op::Cancel,
    Op::Import,
    Op::Discharge,
    Op::Certify,
    Op::Library,
    Op::Snapshot,
    Op::Start,
    Op::Create,
    Op::Find,
];

fn operation(name: &Value) -> Result<Op> {
    let raw = name.as_str().context("Expected an operation name")?;
    Op::deserialize(name).with_context(|| format!("Unknown operation {raw}. Send guide."))
}

fn fields(op: Op) -> &'static str {
    match op {
        Op::Context => "id area role kind budget since offset limit",
        Op::Write => {
            "objective title content kind role formal name language modules tag area scope links lean proves refutes uses requires inputs related check mode wait waitMs timeoutMs"
        }
        Op::Edit => {
            "id revision title content append kind role area scope tag formal modules name language links addLinks removeLinks lean proves refutes uses requires inputs related check mode wait waitMs timeoutMs"
        }
        Op::Check => {
            "id revision certify pin formal title area modules name content lean links proves refutes uses requires related mode wait waitMs timeoutMs"
        }
        Op::Run => {
            "id revision title content language python javascript rust shell inputs links related area tag scope wait waitMs timeoutMs outputLimit"
        }
        Op::Read => "id revision field offset limit budget job",
        Op::Export => "id revision",
        Op::Search | Op::Find | Op::Library => "query kind role area projectFiles limit offset",
        Op::Start => "title content area scope tag formal modules check wait waitMs timeoutMs",
        Op::Create => {
            "kind title content area scope tag formal modules name language links check mode wait waitMs timeoutMs"
        }
        Op::Restore => "id revision fromRevision check mode wait waitMs timeoutMs",
        Op::History | Op::Jobs => "id limit offset",
        Op::List => "budget limit offset",
        Op::Certify => "id revision wait waitMs timeoutMs",
        Op::Discharge => "id revision with title wait waitMs timeoutMs mode",
        Op::Job => "job wait waitMs",
        Op::Cancel => "job",
        Op::Graph => "id layer depth limit offset",
        Op::Events => "since waitMs limit",
        Op::Import => "preview",
        Op::Schema => "for",
        Op::Guide | Op::Snapshot => "",
    }
}

fn options(op: Op) -> Value {
    let mut properties = json!({});
    for key in fields(op)
        .split_whitespace()
        .chain(["root", "agent", "detail"])
    {
        properties[key] = match key {
            "kind" => json!({"type":"string","examples":PRIMITIVES}),
            "area" => {
                json!({"type":"string","description":"Shared line of inquiry. Reuse the exact area from context."})
            }
            "agent" => {
                json!({"type":"string","description":"Stable author name, also settable with --agent"})
            }
            "title" => {
                json!({"type":"string","description":"Short, specific heading for the sidebar. Name the claim, method or result."})
            }
            "role" => {
                json!({"type":"string","examples":["approach","observation","review","reference","handoff"]})
            }
            "field" => {
                json!({"type":"string","enum":["content","formal","source","output","stderr"]})
            }
            "links" | "addLinks" | "removeLinks" => {
                json!({"type":"array","items":{
                    "type":"object","required":["id","rel"],"additionalProperties":false,
                    "properties":{
                        "id":{"type":"string"}, "rel":{"enum":RELS},
                        "revision":{"type":"integer","minimum":1},
                        "version":{"type":"integer","minimum":1},
                        "title":{"type":"string"}, "status":{"type":"string"},
                        "stale":{"type":"boolean"}, "changed":{"type":"boolean"},
                        "pinned":{"type":"boolean"}
                    }
                }})
            }
            "mode" => json!({"enum":["interactive","development"]}),
            "language" => json!({"enum":["lean","python","javascript","rust","shell"]}),
            "layer" => json!({"enum":["proof","research","provenance","all"]}),
            "modules" | "with" | "uses" | "requires" | "inputs" | "related" => {
                json!({"type":"array","items":{"type":"string"}})
            }
            "limit" if matches!(op, Op::Search | Op::Find | Op::Library) => {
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
                json!({"type":"integer","minimum":1,"maximum":if op==Op::Run{crate::experiment::MAX_TIME}else{86_400_000}})
            }
            "depth" => json!({"type":"integer","minimum":1,"maximum":8}),
            "offset" | "waitMs" | "since" => json!({"type":"integer","minimum":0}),
            "preview" | "check" | "pin" | "certify" | "wait" | "detail" | "projectFiles" => {
                json!({"type":"boolean"})
            }
            _ => json!({"type":"string"}),
        }
    }
    properties["op"] = json!({"const":op});
    let required: &[&str] = match op {
        Op::Edit | Op::Export | Op::Certify => &["id", "revision"],
        Op::Restore => &["id", "revision", "fromRevision"],
        Op::Discharge => &["id", "revision", "with"],
        Op::Read | Op::History => &["id"],
        Op::Job | Op::Cancel => &["job"],
        _ => &[],
    };
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}

static SPECS: LazyLock<HashMap<Op, Value>> = LazyLock::new(|| {
    PRIMARY
        .iter()
        .chain(ADVANCED)
        .map(|&op| (op, options(op)))
        .collect()
});

pub(crate) fn describe(q: &Value) -> Result<Value> {
    if let Some(name) = q.get("for") {
        return Ok(options(operation(name)?));
    }
    Ok(json!({
        "operations":PRIMARY, "advanced":ADVANCED, "kinds":PRIMITIVES, "links":RELS,
        "next":{"op":"schema","for":"write"}
    }))
}

// The same schema keywords cover the request, arrays and link objects.
fn validate(value: &Value, spec: &Value, path: &str) -> Result<()> {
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
                let property = spec["properties"].get(key).with_context(|| {
                    format!("Unexpected field {key} on {path}. Request schema for details.")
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
        _ => anyhow::bail!("Unrecognized schema for {path}"),
    }
    Ok(())
}

fn validate_options(q: &Value, op: Op) -> Result<()> {
    let agent = q["agent"].as_str().unwrap_or("main");
    ensure!(
        !agent.trim().is_empty() && agent.len() <= 128,
        "Invalid agent name"
    );
    ensure!(
        q.get("links").is_none() || (q.get("addLinks").is_none() && q.get("removeLinks").is_none()),
        "Replace links or patch them separately"
    );
    ensure!(
        op != Op::Start && q.get("objective").is_none() || q.get("root").is_none(),
        "A new investigation creates its own root"
    );
    if op == Op::Read && q.get("job").is_some() {
        ensure!(
            q.get("revision").is_some()
                && matches!(q["field"].as_str(), Some("output" | "stderr" | "source")),
            "Use a job with a revision and an output, stderr or source page"
        );
    }
    if q["certify"] == true {
        ensure!(
            q.get("mode").is_none(),
            "Choose a check mode or certify, separately"
        );
    }
    if matches!(op, Op::Check | Op::Run) && q.get("id").is_some() {
        ensure!(
            q.get("revision").is_some(),
            "Provide current revision with id"
        );
        for k in q.as_object().context("Expected a request")?.keys() {
            ensure!(
                matches!(
                    k.as_str(),
                    "op" | "agent"
                        | "detail"
                        | "root"
                        | "id"
                        | "revision"
                        | "certify"
                        | "pin"
                        | "wait"
                        | "waitMs"
                        | "mode"
                        | "timeoutMs"
                        | "outputLimit"
                ),
                "Use edit to change {k} on a saved record"
            );
        }
    } else if matches!(op, Op::Check | Op::Run) {
        ensure!(q.get("revision").is_none(), "Supply an ID with revision");
    }
    Ok(())
}

pub(crate) fn normalize(q: &mut Value) -> Result<Op> {
    let object = q.as_object_mut().context("Expected one JSON object")?;
    let requested = object.entry("op").or_insert_with(|| json!("context"));
    let op = operation(requested)?;
    let spec = SPECS.get(&op).context("Missing operation schema")?;
    validate(
        q,
        spec,
        q["op"].as_str().context("Expected an operation name")?,
    )?;
    validate_options(q, op)?;
    match op {
        Op::Context | Op::Search | Op::Find | Op::Library => {
            if let Some(kind) = q["kind"].as_str() {
                ensure!(
                    KINDS.contains(&kind) || PRIMITIVES.contains(&kind) || kind == "file",
                    "Unknown kind"
                );
            }
        }
        Op::Run | Op::Check if q.get("id").is_some() => {}
        Op::Create | Op::Edit | Op::Write | Op::Run | Op::Check => return normalize_record(q, op),
        _ => {}
    }
    Ok(op)
}

fn normalize_record(q: &mut Value, op: Op) -> Result<Op> {
    for code in ["python", "javascript", "rust", "shell", "lean"] {
        if let Some(body) = q
            .as_object_mut()
            .context("Expected a request")?
            .remove(code)
        {
            ensure!(
                q.get("content").is_none() && q.get("language").is_none(),
                "Give one program, or language and content"
            );
            q["language"] = json!(code);
            q["content"] = body;
        }
    }
    if let Some(title) = q
        .as_object_mut()
        .context("Expected a request")?
        .remove("objective")
    {
        ensure!(
            q.get("title").is_none()
                && q.get("kind").is_none()
                && q.get("role").is_none()
                && q.get("language").is_none()
                && q.get("proves").is_none()
                && q.get("refutes").is_none(),
            "Use objective for a new problem"
        );
        q["title"] = title;
        q["op"] = json!("start");
    }
    // Replacing an argument's full link list must preserve its prose role.
    // For new records, an explicit conclusion and a shortcut are equivalent.
    let proving = q.get("proves").is_some()
        || q.get("refutes").is_some()
        || op != Op::Edit
            && q["links"].as_array().is_some_and(|links| {
                links
                    .iter()
                    .any(|link| matches!(link["rel"].as_str(), Some("proves" | "refutes")))
            });
    let link_key = if op == Op::Edit { "addLinks" } else { "links" };
    for (key, rel) in [
        ("proves", "proves"),
        ("refutes", "refutes"),
        ("uses", "uses"),
        ("requires", "requires"),
        ("inputs", "input"),
        ("related", "related"),
    ] {
        if let Some(ids) = q.as_object_mut().context("Expected a request")?.remove(key) {
            ensure!(
                op != Op::Edit || q.get("links").is_none(),
                "Use either link shortcuts or a full replacement"
            );
            let ids = if let Value::Array(ids) = ids {
                ids
            } else {
                vec![ids]
            };
            if q.get(link_key).is_none() {
                q[link_key] = json!([])
            }
            for id in ids {
                q[link_key]
                    .as_array_mut()
                    .context("Expected an array of links")?
                    .push(json!({"id":id,"rel":rel}))
            }
        }
    }
    if q["op"] == "start" {
        return Ok(Op::Start);
    }
    if op == Op::Run {
        ensure!(
            q["content"].is_string() && q["language"].as_str().is_some_and(|s| s != "lean"),
            "Supply python, javascript, rust, shell, or a saved program ID and revision"
        );
        q["kind"] = json!("experiment");
        return Ok(op);
    }
    let explicit = q["kind"].as_str();
    let supplied = q["role"].as_str();
    if let Some(role) = supplied {
        ensure!(
            KINDS.contains(&role)
                && primitive(role) == "document"
                && explicit.is_none_or(|k| k == "document" || k == role),
            "Use a document role such as observation or handoff"
        );
    }
    let inferred = if proving {
        "proof"
    } else if q["language"] == "lean" {
        "definition"
    } else if q["language"].is_string() {
        "experiment"
    } else if op != Op::Edit && q.get("formal").is_some() {
        "statement"
    } else {
        "note"
    };
    let kind = match supplied.or(explicit) {
        Some("program") => "experiment",
        Some("document") if inferred == "definition" => "definition",
        Some("document") => "note",
        Some(k) => k,
        None => inferred,
    };
    ensure!(
        kind != "problem" && KINDS.contains(&kind),
        "Use document, program, statement, proof or artifact"
    );
    // An edit with Lean source may be updating an existing proof. Let the
    // model inspect the current record before assigning a declaration role.
    if op != Op::Edit || explicit.is_some() || supplied.is_some() || inferred == "proof" {
        q["kind"] = json!(kind);
    }
    Ok(op)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_and_runtime_use_the_same_operation_names_and_fields() -> Result<()> {
        assert_eq!(SPECS.len(), PRIMARY.len() + ADVANCED.len());
        for op in PRIMARY.iter().chain(ADVANCED) {
            let name = json!(op);
            assert_eq!(operation(&name)?, *op);
            let schema = describe(&json!({"for":name}))?;
            assert_eq!(schema, SPECS[op]);
            assert_eq!(schema["properties"]["op"]["const"], name);
            assert!(normalize(&mut json!({"op":op,"typo":true})).is_err());
        }
        for mut example in guide()["examples"].as_array().unwrap().clone() {
            normalize(&mut example)?;
        }
        Ok(())
    }

    #[test]
    fn agent_guide_requests_use_the_public_schema() -> Result<()> {
        for block in include_str!("../AGENTS.md").split("```jsonl").skip(1) {
            let (examples, _) = block.split_once("```").context("Unclosed JSONL block")?;
            for line in examples.trim().lines() {
                let mut example = serde_json::from_str(line)?;
                normalize(&mut example).with_context(|| format!("Invalid example {line}"))?;
            }
        }
        Ok(())
    }

    #[test]
    fn contradictory_options_fail_before_any_work_is_submitted() {
        for mut q in [
            json!({"op":"run","id":"@1","revision":1,"python":"print(1)"}),
            json!({"op":"check","id":"@1","revision":1,"certify":true,"mode":"interactive"}),
            json!({"op":"check","id":"@1","revision":1,"area":"Parity"}),
            json!({"op":"write","objective":"Two","root":"one"}),
            json!({"op":"edit","id":"@1","revision":1,"links":[],"addLinks":[]}),
            json!({"op":"read","id":"@1","job":"other","field":"content"}),
            json!({"op":"search","limit":101}),
            json!({"op":"graph","limit":201}),
            json!({"op":"write","related":[1]}),
            json!({"op":"write","links":[{"id":"@1","rel":"related","typo":true}]}),
        ] {
            assert!(normalize(&mut q).is_err(), "{q}");
        }
    }

    #[test]
    fn explicit_conclusions_match_the_inline_check_shortcuts() -> Result<()> {
        for direction in ["proves", "refutes"] {
            let mut shortcut = json!({"op":"check","content":"trivial"});
            shortcut[direction] = json!("@1");
            let mut explicit = json!({
                "op":"check","content":"trivial","links":[{"rel":direction,"id":"@1"}]
            });
            assert_eq!(normalize(&mut shortcut)?, Op::Check);
            assert_eq!(normalize(&mut explicit)?, Op::Check);
            assert_eq!(explicit, shortcut);
            assert_eq!(explicit["kind"], "proof");
        }
        Ok(())
    }
}
