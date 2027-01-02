//! All transports share the same schema and typed command decoder.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
mod change;
mod command;
mod schema;
pub(crate) use command::{
    Command, ContextMode, Execution, Mutation, Query, SearchOptions, SearchSources, Subject, decode,
};
pub(crate) use schema::{COMPACT, SPECS};
use schema::{describe, validate};

mod help;
pub use help::{demo, guide, schema};

pub(crate) const MAX_SEARCH_HITS: usize = 100;
pub(crate) const MAX_GRAPH_NODES: usize = 200;

/// A local record ID is only meaningful in its investigation. Use the same
/// identity for reusable pins, projected links and their read requests.
pub(crate) fn reference(root: impl Serialize, id: impl Serialize, revision: Option<i64>) -> Value {
    let mut pin = json!({"root":root, "id":id});
    if let Some(revision) = revision {
        pin["revision"] = revision.into();
    }
    pin
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Op {
    #[default]
    Context,
    #[serde(alias = "find")]
    Search,
    Read,
    Write,
    Run,
    #[serde(alias = "certify")]
    Check,
    Export,
    Finalize,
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
    Library,
    Snapshot,
}

pub(crate) struct Primary {
    pub op: Op,
    pub description: &'static str,
    pub read_only: bool,
}

pub(crate) const PRIMARY: &[Primary] = &[
    Primary {
        op: Op::Open,
        read_only: false,
        description: "Start or resume by objective. Share the returned root UUID.",
    },
    Primary {
        op: Op::Context,
        read_only: true,
        description: "Resume by root or focus on a record.",
    },
    Primary {
        op: Op::Search,
        read_only: true,
        description: "Find records, Lean helpers or source files. Reuse returned pins.",
    },
    Primary {
        op: Op::Read,
        read_only: true,
        description: "Read a record by ID. Supply revision for history.",
    },
    Primary {
        op: Op::Write,
        read_only: false,
        description: "Save a record. Edits require id and revision. Omit unchanged lists, replace with [] to clear.",
    },
    Primary {
        op: Op::Run,
        read_only: false,
        description: "Run a saved program with id and revision, or supply code. Use scratch for trials.",
    },
    Primary {
        op: Op::Check,
        read_only: false,
        description: "Check inline Lean or a saved id and revision. Use scratch for trials or certify for fresh replay.",
    },
    Primary {
        op: Op::Finalize,
        read_only: false,
        description: "Certify and export the root proof. Include paper for a PDF. For Palomar use propolis_run with op=finalize, format=palomar and metadata.",
    },
];

// Only response links carry the selected workspace. Never store it on a pin.
#[derive(Clone, Copy, Default, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Route(pub Option<u64>);

impl Route {
    pub fn request(self, mut request: Value) -> Value {
        if let Some(key) = self.0 {
            request["workspace"] = format!("{key:016x}").into();
        }
        request
    }
}

fn primary_ops() -> Vec<Op> {
    PRIMARY.iter().map(|entry| entry.op).collect()
}

pub(crate) const GOAL: &str = "Prove or refute the original question unconditionally in Lean. Save a rigorous Markdown proof.";
pub(crate) const COMPLETION: &str = "Add the manuscript ID as paper to finishRequest. Return pdf and directory. Use Palomar only on request.";

const ADVANCED: &[Op] = &[
    Op::Guide,
    Op::Schema,
    Op::Export,
    Op::List,
    Op::History,
    Op::Restore,
    Op::Graph,
    Op::Events,
    Op::Job,
    Op::Jobs,
    Op::Cancel,
    Op::Library,
    Op::Snapshot,
];

pub(crate) fn operation(name: &Value) -> Result<Op> {
    let raw = name.as_str().context("Expected an operation name")?;
    ensure!(
        raw != "import",
        "For format-1 migration use Propolis 0.2.0. See docs/operations.md#older-notebooks."
    );
    if raw == "discharge" {
        anyhow::bail!(
            "Submit an ordinary check with uses listing the implication and its premise proofs"
        );
    }
    Op::deserialize(name)
        .map_err(|_| anyhow::anyhow!("Unknown operation {raw:.64}. Send {{\"op\":\"schema\"}}."))
}

fn validate_request(q: &mut Value) -> Result<Op> {
    let op = crate::compat::canonical(q)?;
    let spec = SPECS.get(&op).context("Missing operation schema")?;
    validate(
        op,
        q,
        spec,
        q["op"].as_str().context("Expected an operation name")?,
    )
    .map_err(|err| crate::Failure::invalid(op, err))?;
    let agent = q["agent"].as_str().unwrap_or("main");
    ensure!(
        !agent.trim().is_empty() && agent.len() <= 128,
        "Invalid agent name"
    );
    for key in ["id", "job", "compareTo"] {
        ensure!(
            q[key].as_str().is_none_or(|s| !s.trim().is_empty()),
            "Provide {key}"
        );
    }
    Ok(op)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_and_runtime_use_the_same_operation_names_and_fields() -> Result<()> {
        assert_eq!(SPECS.len(), PRIMARY.len() + ADVANCED.len());
        for op in SPECS.keys() {
            let name = json!(op);
            assert_eq!(operation(&name)?, *op);
            let schema = describe(&json!({"for":name}))?;
            assert_eq!(schema, SPECS[op]);
            assert_eq!(schema["properties"]["op"]["const"], name);
            assert!(decode(json!({"op":op,"typo":true})).is_err());
        }
        for example in guide()["examples"].as_array().unwrap().clone() {
            decode(example)?;
        }
        Ok(())
    }

    #[test]
    fn compact_schema_only_contains_supported_fields() {
        let schema = schema();
        let fields = schema["properties"].as_object().unwrap();
        for (key, field) in fields {
            if key != "op" {
                let specs = PRIMARY
                    .iter()
                    .map(|p| p.op)
                    .chain([Op::Schema])
                    .filter_map(|op| COMPACT[&op]["properties"].get(key));
                assert!(specs.clone().next().is_some(), "{key}");
                for spec in specs {
                    assert_eq!(field["type"], spec["type"], "{key}");
                    for (attr, value) in field.as_object().unwrap() {
                        assert_eq!(spec.get(attr), Some(value), "{key}.{attr}");
                    }
                }
            }
        }
        assert_eq!(fields["op"]["examples"], json!(primary_ops()));
        assert!(fields.contains_key("for"));
        assert!(fields.contains_key("name"));
        assert!(fields.contains_key("paper"));
        assert_eq!(fields["timeoutMs"], json!({"type":"integer","minimum":1}));
        assert_eq!(fields["offset"]["minimum"], 0);
        assert!(fields["kind"].get("examples").is_some());
        for op in PRIMARY.iter().map(|p| p.op) {
            for field in SPECS[&op]["required"].as_array().unwrap() {
                assert!(
                    COMPACT[&op]["properties"]
                        .get(field.as_str().unwrap())
                        .is_some()
                );
            }
        }
        assert!(!fields.contains_key("pageGuard"));
        assert!(SPECS[&Op::Search]["properties"]["pageGuard"].is_object());
    }

    #[test]
    fn structural_rules_match_named_and_raw_requests() {
        for (op, args) in [
            (Op::Open, json!({"objective":"Title","root":"old"})),
            (Op::Open, json!({"formal":"P"})),
            (Op::Context, json!({"limit":1})),
            (Op::Context, json!({"revision":2})),
            (Op::Context, json!({"review":true})),
            (Op::Context, json!({"id":"@1","limit":1,"review":true})),
            (Op::Context, json!({"id":"@1","limit":1,"area":"A"})),
            (Op::Run, json!({"id":"@1","revision":1,"python":"pass"})),
            (Op::Write, json!({"append":"text"})),
        ] {
            assert!(
                validate(op, &args, &COMPACT[&op], "tool").is_err(),
                "{args}"
            );
            let mut raw = args;
            raw["op"] = json!(op);
            assert!(validate_request(&mut raw).is_err(), "{raw}");
        }
        for (mut raw, expected) in [
            (
                json!({"op":"finalize","id":"@1","format":"paper"}),
                "Provide paper for format",
            ),
            (
                json!({"op":"finalize","id":"@1","paper":"@2","format":"palomar"}),
                "Provide metadata for format",
            ),
            (
                json!({"op":"read","id":"@1","job":"abc"}),
                "Provide revision for job",
            ),
        ] {
            assert_eq!(
                validate_request(&mut raw).unwrap_err().to_string(),
                expected
            );
        }
        assert!(
            validate_request(&mut json!({"op":"finalize","id":"@1","paper":"@2","format":"paper"}))
                .is_ok()
        );
        assert!(decode(json!({"op":"context","review":false})).is_ok());
    }

    #[test]
    fn every_named_schema_is_a_closed_subset_of_the_operation() {
        for entry in PRIMARY {
            let op = entry.op;
            let named = &COMPACT[&op];
            let full = &SPECS[&op];
            let fields = named["properties"].as_object().unwrap();
            assert_eq!(named["required"], full["required"]);
            for (key, spec) in fields {
                assert_eq!(&full["properties"][key], spec, "{op:?}.{key}");
            }
            for (key, dependencies) in full["dependentRequired"].as_object().into_iter().flatten() {
                if fields.contains_key(key) {
                    assert_eq!(&named["dependentRequired"][key], dependencies);
                    for dep in dependencies.as_array().unwrap() {
                        assert!(
                            fields.contains_key(dep.as_str().unwrap()),
                            "{op:?}.{key} requires {dep}"
                        );
                    }
                }
            }
            if let Some(required) = full["then"]["required"].as_array() {
                for key in full["if"]["required"].as_array().unwrap() {
                    if fields.contains_key(key.as_str().unwrap()) {
                        assert!(
                            required
                                .iter()
                                .all(|k| fields.contains_key(k.as_str().unwrap()))
                        );
                    }
                }
            }
        }
        for op in [Op::Write, Op::Run, Op::Check] {
            assert!(decode(json!({"op":op,"id":"@1"})).is_err());
            assert!(decode(json!({"op":op,"revision":1})).is_err());
            assert_eq!(COMPACT[&op]["dependentRequired"]["id"], json!(["revision"]));
        }
        assert!(COMPACT[&Op::Finalize]["properties"].get("format").is_none());
        assert!(SPECS[&Op::Finalize]["properties"]["metadata"].is_object());
    }

    #[test]
    fn compatibility_names_reach_only_the_canonical_handlers() -> Result<()> {
        let Command::Search(search, _) = decode(json!({"op":"find","query":"parity"}))? else {
            panic!("expected search")
        };
        assert_eq!(search.request(), json!({"op":"search","query":"parity"}));
        let certify = change(json!({"op":"certify","id":"@1","revision":1}))?;
        assert!(matches!(
            certify.execution,
            Execution::Check {
                mode: crate::lean::Mode::Certify,
                ..
            }
        ));
        assert!(matches!(certify.subject, Subject::Saved(_)));
        assert!(decode(json!({"op":"certify"})).is_err());
        assert!(
            decode(json!({"op":"import"}))
                .unwrap_err()
                .to_string()
                .contains("0.2.0")
        );
        Ok(())
    }

    fn change(q: Value) -> Result<Box<Mutation>> {
        let Command::Change(m) = decode(q)? else {
            anyhow::bail!("Expected mutation")
        };
        Ok(m)
    }

    #[test]
    fn agent_guide_requests_use_the_public_schema() -> Result<()> {
        assert_eq!(guide()["workflow"][0], crate::WORKSPACE_HINT);
        for (path, guide) in [
            ("AGENTS.md", include_str!("../AGENTS.md")),
            (
                "SKILL.md",
                include_str!("../plugins/propolis/skills/propolis/SKILL.md"),
            ),
        ] {
            assert!(guide.contains(crate::WORKSPACE_HINT), "{path}");
            let mut count = 0;
            for block in guide.split("```jsonl").skip(1) {
                let (examples, _) = block
                    .split_once("```")
                    .with_context(|| format!("Unclosed JSONL block in {path}"))?;
                for line in examples.trim().lines() {
                    let context = || format!("Invalid example in {path}: {line}");
                    let example = serde_json::from_str(line).with_context(context)?;
                    decode(example).with_context(context)?;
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
        let err = decode(json!({"op":"x".repeat(4096)})).unwrap_err();
        let message = format!("{err:#}");
        assert!(message.contains("schema") && message.len() < 160);
        for q in [
            json!({"op":"run","id":"@1","revision":1,"python":"print(1)"}),
            json!({"op":"check","id":"@1","revision":1,"certify":true,"mode":"interactive"}),
            json!({"op":"check","id":"@1","revision":1,"area":"Parity"}),
            json!({"op":"write","objective":"Two","root":"one"}),
            json!({"op":"edit","id":"@1","revision":1,"links":[],"addLinks":[]}),
            json!({"op":"read","id":"@1","job":"other","field":"content"}),
            json!({"op":"read","id":"@1","revision":1,"job":"j","detail":true,"offset":1}),
            json!({"op":"check","id":"@1","revision":1,"pin":true,"certify":true}),
            json!({"op":"check","pin":true,"formal":"True"}),
            json!({"op":"write","id":"@1","revision":1,"content":"x","append":"y"}),
            json!({"op":"run","python":"print(1)","rust":"fn main() {}"}),
            json!({"op":"finalize"}),
            json!({"op":"finalize","id":"@1","revision":0}),
            json!({"op":"finalize","id":"@1","path":"custom.lean"}),
            json!({"op":"finalize","id":"@1","certify":false}),
            json!({"op":"search","limit":101}),
            json!({"op":"context","limit":1}),
            json!({"op":"context","review":true,"id":"@1","offset":1}),
            json!({"op":"context","review":true,"id":"@1","area":"Cases"}),
            json!({"op":"context","id":"@1","limit":1,"since":3}),
            json!({"op":"context","kind":"file"}),
            json!({"op":"search","mathlib":true,"query":"omega","kind":"proof"}),
            json!({"op":"search","kind":"file","area":"Geometry"}),
            json!({"op":"library","kind":"file","projectFiles":false}),
            json!({"op":"search","projectFiles":true}),
            json!({"op":"graph","limit":201}),
            json!({"op":"write","related":[1]}),
            json!({"op":"write","links":[{"id":"@1","rel":"related","typo":true}]}),
        ] {
            assert!(decode(q.clone()).is_err(), "{q}");
        }
    }

    #[test]
    fn explicit_conclusions_match_the_inline_check_shortcuts() -> Result<()> {
        for direction in ["proves", "refutes"] {
            let mut shortcut = json!({"op":"check","content":"trivial"});
            shortcut[direction] = json!("@1");
            let explicit = change(json!({
                "op":"check","content":"trivial","links":[{"rel":direction,"id":"@1","version":1}]
            }))?;
            let shorthand = change(shortcut)?;
            assert_eq!(explicit.draft.links, shorthand.draft.links);
            assert_eq!(shorthand.draft.kind, Some(crate::Kind::Proof));
            assert_eq!(explicit.draft.kind, shorthand.draft.kind);
        }
        Ok(())
    }

    #[test]
    fn every_program_shortcut_has_the_same_inline_and_saved_rules() -> Result<()> {
        for &language in crate::experiment::LANGUAGES {
            let mut inline = json!({"op":"run"});
            inline[language] = json!("example");
            let m = change(inline.clone())?;
            assert_eq!(m.draft.kind, Some(crate::Kind::Program));
            assert_eq!(m.draft.language.as_deref(), Some(language));
            assert_eq!(m.draft.content.as_deref(), Some("example"));
            inline["id"] = json!("@1");
            inline["revision"] = json!(1);
            assert!(decode(inline).is_err());
        }
        Ok(())
    }

    #[test]
    fn scoped_pins_are_identical_for_replacements_and_edits() -> Result<()> {
        let mut shortcut = json!({"op":"write","content":"Therefore","inputs":[{"root":"A","id":"@1","revision":4}]});
        let new = change(shortcut.clone())?;
        shortcut["id"] = json!("@2");
        shortcut["revision"] = json!(1);
        let edit = change(shortcut)?;
        assert!(edit.draft.links.is_none());
        assert_eq!(new.draft.links.as_ref().unwrap(), &edit.draft.add_links);
        let pin = &edit.draft.add_links[0];
        assert_eq!(pin.root.as_deref(), Some("A"));
        assert_eq!(pin.revision, Some(4));
        assert_eq!(pin.version, None);
        Ok(())
    }

    #[test]
    fn continuations_round_trip_without_carrying_authorship() -> Result<()> {
        for request in [
            json!({"op":"search","projectFiles":false,"kind":"observation","pageGuard":"abc","offset":2}),
            json!({"op":"read","id":"@1","revision":1,"job":"J","detail":true}),
            json!({"op":"read","id":"@2","revision":2,"field":"output","job":"J","offset":5,"review":true}),
        ] {
            let mut input = request;
            input["agent"] = json!("alice");
            let (Command::Query(q) | Command::Search(q, _)) = decode(input)? else {
                panic!("expected query")
            };
            let next = q.request();
            assert!(next.get("agent").is_none());
            let (Command::Query(resumed) | Command::Search(resumed, _)) = decode(next.clone())?
            else {
                panic!("expected continuation")
            };
            assert_eq!(resumed.request(), next);
        }
        Ok(())
    }
}
