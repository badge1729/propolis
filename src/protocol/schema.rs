//! One vocabulary for discovery and validation on every transport.
use super::{ADVANCED, MAX_GRAPH_NODES, MAX_SEARCH_HITS, Op, PRIMARY, operation, primary_ops};
use crate::model::{PRIMITIVES, RELS};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::LazyLock};

// Saved runs and checks accept only execution options. Supplying a body
// creates a new record, never an implicit edit to a shared revision.
fn inline(op: Op, compact: bool) -> impl Iterator<Item = &'static str> {
    let (common, advanced) = match op {
        Op::Check => (
            "formal modules name lean proves refutes uses requires",
            "title area content links related",
        ),
        Op::Run => (
            "inputs",
            "language title content links related area tag scope witness",
        ),
        _ => ("", ""),
    };
    let languages = if op == Op::Run {
        crate::experiment::LANGUAGES
    } else {
        &[]
    };
    common
        .split_whitespace()
        .chain(languages.iter().copied())
        .chain(advanced.split_whitespace().filter(move |_| !compact))
}

// Declare each field once. Named tools omit the advanced group, while raw
// requests and per-operation schemas always use the complete vocabulary.
fn options(op: Op, compact: bool) -> Value {
    let (required, common, advanced): (&[&str], &str, &str) = match op {
        Op::Open => (
            &[],
            "objective content formal modules distinct",
            "area kind budget since",
        ),
        Op::Context => (
            &[],
            "id revision area kind budget since limit review",
            "offset pageGuard",
        ),
        Op::Search | Op::Library => (
            &[],
            "query kind area projectFiles mathlib limit",
            "offset pageGuard",
        ),
        Op::Read => (&["id"], "revision field offset limit budget review", "job"),
        Op::Write => (
            &[],
            "id revision title content append kind formal name language modules area lean proves refutes uses requires inputs related check",
            "tag scope links addLinks removeLinks wait waitMs timeoutMs witness",
        ),
        Op::Check => (
            &[],
            "id revision certify pin wait waitMs timeoutMs scratch",
            "compareTo",
        ),
        Op::Run => (
            &[],
            "id revision wait waitMs timeoutMs scratch",
            "outputLimit against",
        ),
        Op::Export => (&["id", "revision"], "", ""),
        Op::Finalize => (
            &["id"],
            "revision timeoutMs wait waitMs paper",
            "paperRevision format metadata",
        ),
        Op::Restore => (
            &["id", "revision", "fromRevision"],
            "check wait waitMs timeoutMs",
            "",
        ),
        Op::History => (&["id"], "limit offset pageGuard", ""),
        Op::Jobs => (&[], "id limit offset pageGuard", ""),
        Op::List => (&[], "budget limit offset pageGuard", ""),
        Op::Job => (&["job"], "wait waitMs budget field offset limit", ""),
        Op::Cancel => (&["job"], "", ""),
        Op::Graph => (&[], "id layer depth limit offset pageGuard", ""),
        Op::Events => (&[], "since waitMs limit", ""),
        Op::Schema => (&[], "for", ""),
        Op::Guide => (&[], "", ""),
        Op::Snapshot => (&[], "compact since pageGuard", ""),
    };
    let mut properties = json!({});
    if !compact {
        properties["op"] = json!({"const":op});
    }
    for key in required
        .iter()
        .copied()
        .chain(common.split_whitespace())
        .chain(advanced.split_whitespace().filter(|_| !compact))
        .chain(inline(op, compact))
        .chain(["root", "agent"])
        .chain((!compact || matches!(op, Op::Read | Op::Context)).then_some("detail"))
    {
        properties[key] = property(op, key);
    }
    let mut spec = json!({"type":"object","properties":properties,"required":required,"additionalProperties":false});
    for rule in rules(op, compact) {
        rule.describe(&mut spec);
    }
    spec
}

// Cross-field constraints belong to operations. Check them directly and
// publish the same rules to clients without interpreting JSON Schema at runtime.
struct Rule {
    keys: &'static str,
    equals: Option<Value>,
    needs: Option<&'static str>,
    excludes: &'static str,
}

fn rules(op: Op, compact: bool) -> impl Iterator<Item = Rule> {
    let needs = |keys, field| Rule {
        keys,
        equals: None,
        needs: Some(field),
        excludes: "",
    };
    let rules = match op {
        Op::Open => vec![
            needs("content formal modules distinct", "objective"),
            Rule {
                keys: "root",
                equals: None,
                needs: None,
                excludes: "objective",
            },
        ],
        Op::Context => vec![
            needs("revision", "id"),
            Rule {
                excludes: "area kind since",
                ..needs("limit offset pageGuard", "id")
            },
            Rule {
                equals: Some(json!(true)),
                excludes: "area kind since limit offset pageGuard",
                ..needs("review", "id")
            },
        ],
        Op::Read => vec![needs("job", "revision")],
        Op::Job => vec![needs("limit offset", "field")],
        Op::Write | Op::Check | Op::Run => vec![
            needs("id", "revision"),
            needs(
                match op {
                    Op::Write => "revision append addLinks removeLinks",
                    Op::Run => "revision against",
                    _ => "revision",
                },
                "id",
            ),
        ],
        Op::Finalize => vec![
            needs("paperRevision format metadata", "paper"),
            Rule {
                equals: Some(json!("palomar")),
                ..needs("format", "metadata")
            },
        ],
        _ => vec![],
    };
    rules
        .into_iter()
        .chain(inline(op, compact).map(|field| Rule {
            keys: "id",
            equals: None,
            needs: None,
            excludes: field,
        }))
}

impl Rule {
    fn describe(&self, spec: &mut Value) {
        for key in self.keys.split_whitespace() {
            if spec["properties"].get(key).is_none() {
                continue;
            }
            if let Some(expected) = &self.equals {
                spec["if"] = json!({"required":[key],"properties":{(key):{"const":expected}}});
            }
            if let Some(field) = self.needs {
                if self.equals.is_some() {
                    spec["then"]["required"] = json!([field]);
                } else {
                    spec["dependentRequired"][key] = json!([field]);
                }
            }
            for field in self.excludes.split_whitespace() {
                if spec["properties"].get(field).is_some() {
                    let constraint = if self.equals.is_some() {
                        &mut spec["then"]
                    } else {
                        &mut spec["dependentSchemas"][key]
                    };
                    constraint["properties"][field] = json!(false);
                }
            }
        }
    }

    fn check(&self, value: &Value) -> Result<()> {
        for key in self.keys.split_whitespace() {
            let Some(actual) = value.get(key) else {
                continue;
            };
            if self
                .equals
                .as_ref()
                .is_some_and(|expected| expected != actual)
            {
                continue;
            }
            if let Some(field) = self.needs {
                ensure!(value.get(field).is_some(), "Provide {field} for {key}");
            }
            for field in self.excludes.split_whitespace() {
                ensure!(value.get(field).is_none(), "Cannot use {field} with {key}");
            }
        }
        Ok(())
    }
}

fn reference() -> Value {
    json!({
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
            json!({"type":"string","description":"ID from context or search."})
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
            json!({"type":"string","description":"Reuse areas or nest as A / B."})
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
            target["description"] =
                json!(format!("Statement to {verb}. Replaces the prior target."));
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
                "uses" => "Evidence or Lean helper pins.",
                "requires" => "Assumed statements. Lean proves an implication.",
                "inputs" => "Ordered stdin records, or uses in prose.",
                _ => "Background only.",
            };
            json!({"type":"array","description":description,"items":reference()})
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

pub(crate) static COMPACT: LazyLock<HashMap<Op, Value>> = LazyLock::new(|| {
    PRIMARY
        .iter()
        .map(|entry| entry.op)
        .chain([Op::Schema])
        .map(|op| (op, options(op, true)))
        .collect()
});

pub(crate) static SPECS: LazyLock<HashMap<Op, Value>> = LazyLock::new(|| {
    PRIMARY
        .iter()
        .map(|entry| entry.op)
        .chain(ADVANCED.iter().copied())
        .map(|op| (op, options(op, false)))
        .collect()
});

pub(crate) fn describe(q: &Value) -> Result<Value> {
    if let Some(name) = q.get("for") {
        return Ok(SPECS[&operation(name)?].clone());
    }
    Ok(json!({
        "operations":primary_ops(), "advanced":ADVANCED, "kinds":PRIMITIVES, "links":RELS,
        "next":{"op":"schema","for":"write"}
    }))
}

fn required(value: &Value, names: &Value, path: &str) -> Result<()> {
    for name in names.as_array().into_iter().flatten() {
        let key = name.as_str().context("Invalid required field in schema")?;
        ensure!(value.get(key).is_some(), "Provide {key} for {path}");
    }
    Ok(())
}

pub(super) fn validate(op: Op, value: &Value, spec: &Value, path: &str) -> Result<()> {
    validate_field(value, spec, path)?;
    for rule in rules(op, false) {
        rule.check(value)?;
    }
    Ok(())
}

// The same schema keywords cover the request, arrays and link objects.
fn validate_field(value: &Value, spec: &Value, path: &str) -> Result<()> {
    if let Some(choices) = spec["anyOf"].as_array() {
        ensure!(
            choices
                .iter()
                .any(|s| validate_field(value, s, path).is_ok()),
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
                validate_field(field, property, key)?;
            }
            required(value, &spec["required"], path)?;
        }
        Some("array") => {
            for item in value
                .as_array()
                .with_context(|| format!("Expected an array for {path}"))?
            {
                validate_field(item, &spec["items"], path)?;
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
