//! Decode semantic relationships after validating the public field schema.
use super::{Execution, Mutation, Op, Subject, command::Revision};
use crate::{
    Kind, experiment,
    lean::Mode,
    model::{Draft, Pin, is_material},
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(untagged)]
enum Reference {
    Id(String),
    Revision {
        root: Option<String>,
        id: String,
        revision: i64,
    },
}

impl Reference {
    fn pin(self, rel: &str) -> Pin {
        // Bare material references are safe only before a substantive edit.
        let (root, id, revision, version) = match self {
            Self::Id(id) => (None, id, None, is_material(rel).then_some(1)),
            Self::Revision { root, id, revision } => (root, id, Some(revision), None),
        };
        Pin {
            root,
            id,
            rel: rel.into(),
            revision,
            version,
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Options {
    id: Option<String>,
    revision: Option<i64>,
    from_revision: Option<i64>,
    against: Option<i64>,
    check: bool,
    certify: bool,
    pin: bool,
    compare_to: Option<String>,
    output_limit: Option<u64>,
    scratch: bool,
    wait: Option<bool>,
    wait_ms: Option<u64>,
    timeout_ms: Option<u64>,
    detail: bool,
    root: Option<String>,
    agent: Option<String>,
}

impl Mutation {
    pub(super) fn decode(op: Op, wire: Value) -> Result<Self> {
        let opts = Options::deserialize(&wire)?;
        let subject = match (op, opts.id, opts.revision) {
            (Op::Finalize, Some(id), revision) => Subject::FinalProof {
                id,
                revision,
                paper: crate::publication::Request::parse(&wire)?,
            },
            (_, None, None) => {
                ensure!(
                    opts.against.is_none(),
                    "Replay a saved witness by id and revision"
                );
                ensure!(
                    ["append", "addLinks", "removeLinks"]
                        .iter()
                        .all(|k| wire.get(k).is_none()),
                    "Supply id and revision to change a record"
                );
                Subject::New
            }
            (_, Some(id), Some(revision)) => {
                if let Some(field) = super::inline_fields(op).find(|k| wire.get(*k).is_some()) {
                    bail!("Use write with id and revision to change {field} on a saved record");
                }
                let at = Revision { id, revision };
                match op {
                    Op::Restore => {
                        Subject::Restore(at, opts.from_revision.context("Provide fromRevision")?)
                    }
                    Op::Write => Subject::Edit(at),
                    _ => match opts.against {
                        Some(against) => Subject::Retest(at, against),
                        None => Subject::Saved(at),
                    },
                }
            }
            _ => bail!("Supply id and revision together for a saved record"),
        };
        ensure!(
            !opts.scratch || matches!(subject, Subject::New) && !opts.pin && !opts.certify,
            "Only inline runs and checks can be scratch work. Save before pinning or certifying."
        );
        ensure!(
            !opts.pin
                || matches!(subject, Subject::Saved(_))
                    && !opts.certify
                    && opts.compare_to.is_none(),
            "Pin a saved objective separately from certifying or comparing a proof"
        );
        let execution = match op {
            Op::Run => Execution::Run {
                output_limit: opts.output_limit.unwrap_or(experiment::DEFAULT_OUTPUT),
            },
            Op::Check if opts.pin => Execution::Pin,
            _ if matches!(op, Op::Check | Op::Finalize) || opts.check => Execution::Check {
                mode: if op == Op::Finalize || opts.certify {
                    Mode::Certify
                } else {
                    Mode::Check
                },
                compare_to: opts.compare_to,
            },
            _ => Execution::Save,
        };
        // A saved run, restore or certification can never carry a draft.
        let draft = match subject {
            Subject::New | Subject::Edit(_) => {
                draft(wire, op, matches!(subject, Subject::Edit(_)), opts.check)?
            }
            _ => Draft::default(),
        };
        Ok(Self {
            root: opts.root,
            agent: opts.agent.unwrap_or_else(|| "main".into()),
            subject,
            draft,
            execution,
            scratch: opts.scratch,
            wait: opts.wait.unwrap_or(true),
            wait_ms: opts.wait_ms,
            timeout_ms: opts.timeout_ms,
            detail: opts.detail,
        })
    }
}

fn draft(mut wire: Value, op: Op, editing: bool, check: bool) -> Result<Draft> {
    let fields = wire.as_object_mut().context("Expected a request")?;
    let mut code = None;
    for language in experiment::LANGUAGES.iter().copied().chain(["lean"]) {
        if let Some(source) = fields.remove(language) {
            ensure!(
                code.is_none()
                    && !fields.contains_key("content")
                    && !fields.contains_key("language"),
                "Give one program, or language and content"
            );
            code = Some((language, String::deserialize(source)?));
        }
    }
    let replacing = fields.contains_key("links");
    let patching = fields.contains_key("addLinks") || fields.contains_key("removeLinks");
    ensure!(
        !replacing || !patching,
        "Replace links or patch them separately"
    );
    ensure!(
        !fields.contains_key("uses") || !fields.contains_key("inputs"),
        "Choose either uses or inputs"
    );
    let mut relations = Vec::new();
    let mut pins = Vec::new();
    for (key, rel) in [
        ("proves", "proves"),
        ("refutes", "refutes"),
        ("uses", "uses"),
        ("requires", "requires"),
        ("inputs", "input"),
        ("related", "related"),
    ] {
        let Some(refs) = fields.remove(key) else {
            continue;
        };
        ensure!(
            !editing || (!replacing && !patching),
            "Use shortcuts, links, or addLinks/removeLinks separately"
        );
        relations.push(rel);
        let ids = match refs {
            Value::Array(ids) => ids,
            one => vec![one],
        };
        for id in ids {
            pins.push(Reference::deserialize(id)?.pin(rel));
        }
    }
    let explicit = fields.remove("kind").map(String::deserialize).transpose()?;
    let mut d: Draft = serde_json::from_value(wire)?;
    if let Some((language, content)) = code {
        d.language = Some(language.into());
        d.content = Some(content);
    }
    ensure!(
        d.append.is_none() || d.content.is_none(),
        "Use append only on edits without content"
    );
    if editing {
        // An empty array still replaces its relation. Keep the pins together
        // with other additions so the workspace loads the same dependencies.
        d.replace_relations = relations;
        d.add_links.extend(pins);
    } else if !pins.is_empty() {
        d.links.get_or_insert_default().extend(pins);
    }
    if d.witness.is_some() {
        ensure!(
            matches!(d.tag.as_deref(), None | Some("counterexample")),
            "A witness has tag counterexample"
        );
        d.tag = Some("counterexample".into());
    }
    let target = d
        .links
        .iter()
        .flatten()
        .chain(&d.add_links)
        .any(|l| matches!(l.rel.as_str(), "proves" | "refutes"));
    let lean = d.language.as_deref() == Some("lean");
    d.kind = Some(match explicit.as_deref().map(Kind::parse).transpose()? {
        _ if op == Op::Run => {
            ensure!(
                d.content.is_some() && d.language.is_some() && !lean,
                "Supply a program or a saved program id and revision"
            );
            Kind::Program
        }
        Some(Kind::Problem) => bail!("Use open for an objective"),
        Some(Kind::Document) if target => Kind::Argument,
        Some(Kind::Document) if lean => Kind::Definition,
        Some(kind) => kind,
        None if target && (op == Op::Check || lean || check) => Kind::Proof,
        None if editing => return Ok(d),
        None if target => Kind::Argument,
        None if lean => Kind::Definition,
        None if d.language.is_some() => Kind::Program,
        None if d.formal.is_some() => Kind::Statement,
        None => Kind::Document,
    });
    Ok(d)
}
