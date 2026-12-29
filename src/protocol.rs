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
    #[serde(alias = "find")]
    Search,
    Read,
    Write,
    Edit,
    Run,
    #[serde(alias = "certify")]
    Check,
    Export,
    Guide,
    Schema,
    Open,
    List,
    History,
    Restore,
    Graph,
    Events,
    Job,
    Jobs,
    Cancel,
    Discharge,
    Library,
    Snapshot,
    Start,
    Create,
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
    Op::Open,
    Op::List,
    Op::History,
    Op::Restore,
    Op::Graph,
    Op::Events,
    Op::Job,
    Op::Jobs,
    Op::Cancel,
    Op::Discharge,
    Op::Library,
    Op::Snapshot,
];

fn operation(name: &Value) -> Result<Op> {
    let raw = name.as_str().context("Expected an operation name")?;
    ensure!(
        raw != "import",
        "For format-1 migration use Propolis 0.2.0. See docs/operations.md#older-notebooks."
    );
    Op::deserialize(name)
        .map_err(|_| anyhow::anyhow!("Unknown operation {raw:.64}. Send {{\"op\":\"schema\"}}."))
}

// Saved runs and checks accept only execution options. Supplying a body
// creates a new record, never an implicit edit to a shared revision.
fn inline_fields(op: Op) -> &'static str {
    match op {
        Op::Check => {
            "formal title area modules name content lean links proves refutes uses requires related"
        }
        Op::Run => {
            "title content language python javascript rust shell inputs links related area tag scope"
        }
        _ => "",
    }
}

fn options(op: Op) -> Value {
    let (required, optional): (&[&str], &str) = match op {
        Op::Open => (&[], "objective area role kind budget since"),
        Op::Context => (&[], "id area role kind budget since offset limit"),
        Op::Search | Op::Library => (&[], "query kind role area projectFiles limit offset"),
        Op::Read => (&["id"], "revision field offset limit budget job"),
        Op::Write => (
            &[],
            "objective title content kind role formal name language modules tag area scope links lean proves refutes uses requires inputs related check mode wait waitMs timeoutMs",
        ),
        Op::Edit => (
            &["id", "revision"],
            "title content append kind role area scope tag formal modules name language links addLinks removeLinks lean proves refutes uses requires inputs related check mode wait waitMs timeoutMs",
        ),
        Op::Check => (&[], "id revision certify pin mode wait waitMs timeoutMs"),
        Op::Run => (&[], "id revision wait waitMs timeoutMs outputLimit"),
        Op::Export => (&["id", "revision"], ""),
        Op::Start => (
            &[],
            "title content area scope tag formal modules check wait waitMs timeoutMs",
        ),
        Op::Create => (
            &[],
            "kind title content area scope tag formal modules name language links check mode wait waitMs timeoutMs",
        ),
        Op::Restore => (
            &["id", "revision", "fromRevision"],
            "check mode wait waitMs timeoutMs",
        ),
        Op::History => (&["id"], "limit offset"),
        Op::Jobs => (&[], "id limit offset"),
        Op::List => (&[], "budget limit offset"),
        Op::Discharge => (
            &["id", "revision", "with"],
            "title wait waitMs timeoutMs mode",
        ),
        Op::Job => (&["job"], "wait waitMs"),
        Op::Cancel => (&["job"], ""),
        Op::Graph => (&[], "id layer depth limit offset"),
        Op::Events => (&[], "since waitMs limit"),
        Op::Schema => (&[], "for"),
        Op::Guide | Op::Snapshot => (&[], ""),
    };
    let mut properties = json!({"op":{"const":op}});
    for key in required
        .iter()
        .copied()
        .chain(optional.split_whitespace())
        .chain(inline_fields(op).split_whitespace())
        .chain(["root", "agent", "detail"])
    {
        properties[key] = property(op, key);
    }
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}

fn property(op: Op, key: &str) -> Value {
    match key {
        "kind" => json!({"type":"string","examples":PRIMITIVES}),
        "root" => json!({"type":"string","description":"Investigation UUID"}),
        "area" => json!({"type":"string","description":"Reuse the area from context"}),
        "agent" => json!({"type":"string","description":"Stable author name"}),
        "objective" => {
            json!({"type":"string","description":"Open by exact title with open, or start a new investigation with write"})
        }
        "title" => json!({"type":"string","description":"Specific sidebar heading"}),
        "formal" => json!({"type":"string","description":"Lean proposition"}),
        "proves" | "refutes" => {
            json!({"type":"string","description":"Target ID. Use role argument for prose, or a formal target for Lean."})
        }
        "certify" => json!({"type":"boolean","description":"Replay a proof before export"}),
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
        "offset" | "waitMs" | "since" => json!({"type":"integer","minimum":0}),
        "check" | "pin" | "wait" | "detail" | "projectFiles" => {
            json!({"type":"boolean"})
        }
        _ => json!({"type":"string"}),
    }
}

static SPECS: LazyLock<HashMap<Op, Value>> = LazyLock::new(|| {
    // Start and create have different empty-project semantics. Accept old
    // clients, but teach new ones the single write operation.
    PRIMARY
        .iter()
        .chain(ADVANCED)
        .chain(&[Op::Start, Op::Create])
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
                let property = spec["properties"]
                    .get(key)
                    .with_context(|| format!("Unexpected field {key:.64} on {path}"))?;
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
        "Choose either an objective or an existing root"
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
    if matches!(op, Op::Check | Op::Run) {
        let saved = q.get("id").is_some();
        ensure!(
            saved == q.get("revision").is_some(),
            "Supply id and revision together for a saved record"
        );
        if saved
            && let Some(field) = inline_fields(op)
                .split_whitespace()
                .find(|key| q.get(*key).is_some())
        {
            anyhow::bail!("Use edit to change {field} on a saved record")
        }
    }
    Ok(())
}

pub(crate) fn normalize(q: &mut Value) -> Result<Op> {
    let object = q.as_object_mut().context("Expected one JSON object")?;
    let requested = object.remove("op").unwrap_or_else(|| json!("context"));
    let op = operation(&requested)?;
    if requested == "certify" {
        ensure!(
            object.contains_key("id") && !object.contains_key("certify"),
            "Use check with a proof id, revision and certify:true"
        );
        object.insert("certify".into(), true.into());
    }
    object.insert("op".into(), json!(op));
    let spec = SPECS.get(&op).context("Missing operation schema")?;
    validate(
        q,
        spec,
        q["op"].as_str().context("Expected an operation name")?,
    )
    .map_err(|err| anyhow::anyhow!("{err}. See {}", json!({"op":"schema","for":op})))?;
    validate_options(q, op)?;
    match op {
        Op::Open | Op::Context | Op::Search | Op::Library => {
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
    let fields = q.as_object_mut().context("Expected a request")?;
    for code in ["python", "javascript", "rust", "shell", "lean"] {
        if let Some(body) = fields.remove(code) {
            ensure!(
                !fields.contains_key("content") && !fields.contains_key("language"),
                "Give one program, or language and content"
            );
            fields.insert("language".into(), json!(code));
            fields.insert("content".into(), body);
        }
    }
    if let Some(title) = fields.remove("objective") {
        ensure!(
            ["title", "kind", "role", "language", "proves", "refutes"]
                .iter()
                .all(|key| !fields.contains_key(*key)),
            "Use objective for a new problem"
        );
        fields.insert("title".into(), title);
        fields.insert("op".into(), json!(Op::Start));
    }
    let shortcut = fields.contains_key("proves") || fields.contains_key("refutes");
    let link_key = if op == Op::Edit { "addLinks" } else { "links" };
    for (key, rel) in [
        ("proves", "proves"),
        ("refutes", "refutes"),
        ("uses", "uses"),
        ("requires", "requires"),
        ("inputs", "input"),
        ("related", "related"),
    ] {
        if let Some(ids) = fields.remove(key) {
            ensure!(
                op != Op::Edit || !fields.contains_key("links"),
                "Use either link shortcuts or a full replacement"
            );
            let links = fields
                .entry(link_key)
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .context("Expected an array of links")?;
            let link = |id: Value| json!({"id":id,"rel":rel});
            match ids {
                Value::Array(ids) => links.extend(ids.into_iter().map(link)),
                id => links.push(link(id)),
            };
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
    // Replacing all the links on a prose argument must preserve its role.
    let proving = shortcut
        || op != Op::Edit
            && q["links"].as_array().is_some_and(|links| {
                links
                    .iter()
                    .any(|link| matches!(link["rel"].as_str(), Some("proves" | "refutes")))
            });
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
        assert_eq!(SPECS.len(), PRIMARY.len() + ADVANCED.len() + 2);
        for op in SPECS.keys() {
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
    fn compact_schema_only_contains_supported_fields() {
        let schema = schema();
        let fields = schema["properties"].as_object().unwrap();
        for (key, field) in fields {
            if key != "op" {
                assert!(
                    field.is_object() && SPECS.values().any(|s| &s["properties"][key] == field),
                    "{key}"
                );
            }
        }
        assert_eq!(fields["op"]["examples"], json!(PRIMARY));
        assert!(fields.contains_key("for"));
    }

    #[test]
    fn compatibility_names_reach_only_the_canonical_handlers() -> Result<()> {
        let mut search = json!({"op":"find","query":"parity"});
        assert_eq!(normalize(&mut search)?, Op::Search);
        assert_eq!(search["op"], "search");
        let mut certify = json!({"op":"certify","id":"@1","revision":1});
        assert_eq!(normalize(&mut certify)?, Op::Check);
        assert_eq!(
            certify,
            json!({"op":"check","id":"@1","revision":1,"certify":true})
        );
        assert!(normalize(&mut json!({"op":"certify"})).is_err());
        assert!(
            normalize(&mut json!({"op":"import"}))
                .unwrap_err()
                .to_string()
                .contains("0.2.0")
        );
        Ok(())
    }

    #[test]
    fn agent_guide_requests_use_the_public_schema() -> Result<()> {
        for (path, guide) in [
            ("AGENTS.md", include_str!("../AGENTS.md")),
            ("SKILL.md", include_str!("../skills/propolis/SKILL.md")),
        ] {
            let mut count = 0;
            for block in guide.split("```jsonl").skip(1) {
                let (examples, _) = block
                    .split_once("```")
                    .with_context(|| format!("Unclosed JSONL block in {path}"))?;
                for line in examples.trim().lines() {
                    let context = || format!("Invalid example in {path}: {line}");
                    let mut example = serde_json::from_str(line).with_context(context)?;
                    normalize(&mut example).with_context(context)?;
                    count += 1;
                }
            }
            assert!(count > 0, "Missing JSONL examples in {path}");
        }
        Ok(())
    }

    #[test]
    fn contradictory_options_fail_before_any_work_is_submitted() {
        // Do not echo a pasted document or a complete serde variant list.
        let err = normalize(&mut json!({"op":"x".repeat(4096)})).unwrap_err();
        let message = format!("{err:#}");
        assert!(message.contains("schema") && message.len() < 160);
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
