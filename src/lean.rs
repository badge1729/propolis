//! Lean owns parsing, elaboration, declaration discovery and target checks.
//! Rust owns worker lifetime, provenance, deadlines and verification records.
//! Running this worker requires trusted projects, imports and metaprograms.
mod process;
mod project;
mod setup;
#[cfg(test)]
mod tests;

use crate::digest;
use anyhow::{Context, Result, ensure};
use process::{Deadline, Worker};
pub(crate) use project::Observations;
pub use project::fingerprint;
pub(crate) use project::{Compiler, toolchain};
use regex::Regex;
use serde_json::{Value, json};
pub use setup::setup;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{LazyLock, atomic::AtomicBool},
    time::{Duration, Instant},
};

pub(crate) const DEFAULT_TIME: u64 = 120_000;
pub(crate) const MAX_TIME: u64 = 24 * 60 * 60 * 1000;
const WORKER: &str = include_str!("../lean/Verify.lean");
static NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A[\p{L}_][\p{L}\p{M}\p{N}_']*(?:\.[\p{L}_][\p{L}\p{M}\p{N}_']*)*\z").unwrap()
});

pub(crate) fn identifier(name: &str) -> bool {
    NAME.is_match(name)
}

fn array<'a>(request: &'a Value, key: &str) -> Result<&'a [Value]> {
    if request[key].is_null() {
        return Ok(&[]);
    }
    request[key]
        .as_array()
        .map(Vec::as_slice)
        .with_context(|| format!("{key} must be an array"))
}

fn text_field<'a>(object: &'a Value, key: &str) -> Result<Option<&'a str>> {
    let Some(field) = object.get(key) else {
        return Ok(None);
    };
    let text = field
        .as_str()
        .with_context(|| format!("{key} must be a string"))?;
    ensure!(!text.contains('\0'), "{key} cannot contain a NUL byte");
    Ok(Some(text))
}

/// Both the checker and the agent see this declaration. Keep line comments
/// inside the delimiters and preserve the layout of a multiline proposition.
pub(crate) fn theorem_signature(name: &str, target: &str) -> String {
    let compact = format!("theorem {name} : ({target})");
    if target.contains(['\r', '\n'])
        || target.contains("--")
        || compact.chars().count() + " := by".len() > 100
    {
        format!("theorem {name} : (\n{target}\n)")
    } else {
        compact
    }
}

fn indent(draft: &str) -> String {
    let draft = draft.trim_end();
    let draft = draft
        .trim_start()
        .strip_prefix("by")
        .filter(|s| s.is_empty() || s.starts_with(char::is_whitespace))
        .map(|s| s.trim_start_matches(['\r', '\n']))
        .unwrap_or(draft);
    if draft.trim().is_empty() {
        return "  skip".into();
    }
    let len = draft
        .lines()
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.bytes().take_while(|b| b.is_ascii_whitespace()).count())
        .min()
        .unwrap_or_default();
    draft
        .lines()
        .map(|s| format!("  {}", s.get(len..).unwrap_or_default()))
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mode {
    Check,
    Certify,
}

/// Only these fields identify the checked theorem across independent runs.
/// Diagnostic output, timing and job identity may legitimately differ.
#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProofIdentity<'a> {
    pub source_hash: &'a str,
    pub target_hash: &'a str,
    pub theorem: &'a str,
    pub environment: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objective_hash: Option<&'a str>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Receipt<'a> {
    #[serde(flatten)]
    identity: ProofIdentity<'a>,
    mode: Mode,
    axioms: &'a [Value],
    lean_version: &'a str,
    toolchain: &'a str,
    kernel_replay: bool,
    fresh_replay: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    import_check: Option<&'a Value>,
}

enum Subject {
    Statement,
    Proof(String),
    Declaration,
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum Verdict {
    Repair,
    Open,
    Valid,
    Checked,
}

struct Plan {
    pins: Vec<Value>,
    payload: Value,
    local: String,
    subject: Subject,
    audit: Audit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Audit {
    Ordinary,
    Imports,
    Objective,
}

impl Plan {
    fn new(request: &Value, certify: bool) -> Result<Self> {
        let target = text_field(request, "target")?;
        let source = text_field(request, "source")?;
        ensure!(
            target.is_none() || source.is_none(),
            "Specify a Lean target or a standalone source"
        );
        let statement_only = match request.get("statementOnly") {
            Some(flag) => flag.as_bool().context("statementOnly must be a boolean")?,
            None => false,
        };
        let mut pins = Vec::new();
        let mut seen = HashMap::new();
        let mut pieces = Vec::new();
        let mut definitions = 0;
        for key in ["definitions", "helpers"] {
            // The statement must stand on its own in the same context as
            // the independent reference. Proof helpers cannot supply names.
            if statement_only && key == "helpers" {
                break;
            }
            for pin in array(request, key)? {
                let id = text_field(pin, "id")?
                    .filter(|s| !s.trim().is_empty())
                    .context("Missing Lean dependency id")?;
                let src = text_field(pin, "content")?.context("Missing Lean dependency content")?;
                let revision = pin["revision"]
                    .as_u64()
                    .filter(|n| *n > 0)
                    .with_context(|| format!("Missing or invalid revision for Lean input {id}"))?;
                let version = pin.get("version");
                if let Some(v) = version {
                    ensure!(
                        v.as_u64().is_some_and(|n| n > 0),
                        "Invalid version for Lean input {id}"
                    );
                }
                let root = text_field(pin, "root")?;
                let identity = (root, revision, version, src);
                if let Some(old) = seen.insert(id, identity) {
                    ensure!(old == identity, "Conflicting Lean inputs for {id}");
                    continue;
                }
                let mut origin = json!({"id":id,"revision":revision});
                if let Some(root) = root {
                    origin["root"] = json!(root);
                }
                if let Some(version) = version {
                    origin["version"] = version.clone();
                }
                pins.push(origin);
                pieces.push(Value::String(src.to_owned()));
            }
            if key == "definitions" {
                definitions = pieces.len()
            }
        }
        let imports = imports(
            array(request, "modules")?
                .iter()
                .map(|m| m.as_str().context("Expected a Lean module name")),
            target.is_some(),
        )?;
        let mut payload = json!({});
        let (subject, local) = if statement_only {
            let target = target.context("Missing Lean target")?;
            // A definition of type Prop gives Lean a term to elaborate and
            // audit, without assuming the proposition or fabricating a proof.
            let probe = format!("PropolisStatement_{}", &digest(target)[..20]);
            payload["statement"] = json!(probe);
            payload["target"] = json!(target);
            let local = format!(
                "{imports}set_option autoImplicit false in\ndef {probe} : Prop := (\n{target}\n)\n"
            );
            (Subject::Statement, local)
        } else if let Some(target) = target {
            let name = text_field(request, "name")?.unwrap_or("PropolisGoal");
            let mut head = proof_head(&imports, name, target)?;
            if request["palomar"] == true {
                // Retain the original import visibility for the objective seal.
                let mut original = pieces[..definitions].to_vec();
                original.push(Value::String(format!("{head}  sorry\n")));
                payload["original"] = Value::Array(original);
                // Certify the actual module we will ship, including visibility.
                let public = imports
                    .lines()
                    .filter(|l| !l.is_empty())
                    .map(|l| format!("public {l}\n"))
                    .collect::<String>();
                head = format!(
                    "module\n{public}public section\n{}",
                    proof_head("", name, target)?
                );
            }
            let mut challenge = pieces[..definitions].to_vec();
            challenge.push(Value::String(format!("{head}  sorry\n")));
            payload["challenge"] = Value::Array(challenge);
            payload["target"] = json!(target);
            payload["theorem"] = json!(name);
            let draft = text_field(request, "draft")?.unwrap_or_default();
            (Subject::Proof(name.to_owned()), proof_source(&head, draft))
        } else {
            let source = source.context("Missing Lean source or target")?;
            ensure!(!source.trim().is_empty(), "Empty Lean source");
            (Subject::Declaration, format!("{imports}{source}"))
        };
        let direction = match &subject {
            _ if request["scratch"] == true => None,
            Subject::Statement if request["pin"] == true => Some("statement"),
            Subject::Proof(_) => match text_field(request, "objective")? {
                direction @ (None | Some("proves" | "refutes")) => direction,
                _ => anyhow::bail!("Invalid Lean objective direction"),
            },
            _ => None,
        };
        let audit = if let Some(direction) = direction {
            payload["objective"] = json!(direction);
            Audit::Objective
        } else if certify {
            Audit::Imports
        } else {
            Audit::Ordinary
        };
        payload["checkImports"] = json!(audit != Audit::Ordinary);
        payload["incremental"] = json!(!certify && target.is_some());
        pieces.push(Value::String(local.clone()));
        payload["pieces"] = Value::Array(pieces);
        Ok(Self {
            pins,
            payload,
            local,
            subject,
            audit,
        })
    }

    // The worker reports evidence. Classify it once against the submitted
    // subject. Conflicting evidence means the verifier itself failed.
    fn verdict(&self, result: &Value) -> Result<Verdict> {
        let errors = result["errors"].as_array().context("Missing Lean errors")?;
        let gaps = result["gaps"].as_array().context("Missing Lean gaps")?;
        let statement = matches!(self.subject, Subject::Statement);
        let complete = errors.is_empty() && gaps.is_empty();
        ensure!(
            result["kernelReplay"].as_bool() == Some(complete),
            "Inconsistent Lean kernel replay"
        );
        if !complete {
            return Ok(if statement || !errors.is_empty() {
                Verdict::Repair
            } else {
                Verdict::Open
            });
        }
        if self.audit != Audit::Ordinary {
            let evidence = &result["importCheck"];
            ensure!(
                evidence["scope"] == "compiledImports"
                    && evidence["rebuiltFromSource"] == false
                    && evidence["projectModules"].is_u64()
                    && evidence["sourceTimesChecked"].is_u64()
                    && evidence["sourceHashesChecked"].is_u64(),
                "Missing Lean import audit"
            );
        }
        Ok(if statement {
            Verdict::Valid
        } else {
            Verdict::Checked
        })
    }

    // An optional diagram must never change the proof verdict. Discard the
    // whole trace if any edge cannot be tied to this theorem's assembly.
    fn proof_trace(&self, raw: Value) -> Option<Value> {
        #[derive(serde::Deserialize)]
        struct Trace {
            edges: Vec<[usize; 2]>,
            complete: bool,
        }
        let mut trace: Trace = serde_json::from_value(raw).ok()?;
        // Lean can only use earlier pieces. Walk backwards from the final
        // piece so disconnected declarations cannot enter the proof map.
        trace
            .edges
            .sort_unstable_by_key(|&[from, to]| (std::cmp::Reverse(from), to));
        trace.edges.dedup();
        let theorem = self.pins.len();
        let mut reached = vec![false; theorem + 1];
        reached[theorem] = true;
        let mut edges = Vec::with_capacity(trace.edges.len());
        for [from, to] in trace.edges {
            if !*reached.get(from)? || to >= from {
                return None;
            }
            reached[to] = true;
            // The enclosing job owns the theorem ID. An empty ID cannot
            // collide with a helper because Plan::new rejects empty pins.
            let consumer = if from == theorem {
                ""
            } else {
                self.pins[from]["id"].as_str()?
            };
            edges.push(json!([consumer, self.pins[to]["id"]]));
        }
        let inputs: Vec<_> = self
            .pins
            .iter()
            .zip(reached)
            .filter_map(|(pin, used)| used.then_some(pin))
            .collect();
        Some(json!({"inputs":inputs,"edges":edges,"complete":trace.complete}))
    }

    fn annotate(&self, result: &mut Value) -> Result<Value> {
        let fields = result.as_object_mut().context("Invalid Lean response")?;
        let expected = fields
            .remove("expected")
            .context("Missing Lean reference")?;
        let origins: Vec<[u64; 4]> = serde_json::from_value(
            fields
                .remove("origins")
                .context("Missing Lean source map")?,
        )
        .context("Invalid Lean source map")?;
        // Assembly emits disjoint ranges in source order. Validate once,
        // then locate diagnostics and exports without scanning every helper.
        let mut end = 1;
        for &[first, idx, _, count] in &origins {
            ensure!(idx <= self.pins.len() as u64, "Unknown Lean source");
            ensure!(first >= end, "Out-of-order Lean source map");
            end = first
                .checked_add(count)
                .context("Invalid Lean source range")?;
        }
        if let Some(raw) = fields.remove("proofTrace")
            && matches!(self.subject, Subject::Proof(_))
            && fields.get("kernelReplay") == Some(&Value::Bool(true))
            && let Some(trace) = self.proof_trace(raw)
        {
            fields.insert("proofTrace".into(), trace);
        }
        for key in ["errors", "warnings", "gaps", "info", "exports"] {
            let Some(rows) = result[key].as_array_mut() else {
                continue;
            };
            for row in rows.iter_mut() {
                let Some(line) = row["line"].as_u64() else {
                    continue;
                };
                let i = origins.partition_point(|&[first, _, _, count]| first + count <= line);
                let Some(&[first, idx, base, _]) = origins.get(i).filter(|row| row[0] <= line)
                else {
                    continue;
                };
                row["line"] = json!(
                    base.checked_add(line - first)
                        .context("Invalid Lean line number")?
                );
                if let Some(pin) = self.pins.get(idx as usize) {
                    row["source"] = pin["id"].clone();
                    row["revision"] = pin["revision"].clone();
                }
            }
            if key == "exports" {
                rows.retain(|x| x["source"].is_null());
                rows.sort_by_key(|x| x["line"].as_u64());
            }
        }
        result["reused"] = json!(self.pins);
        result["localSource"] = json!(self.local);
        Ok(expected)
    }
}

/// Shared by top-level submissions and pinned helpers. Only a top-level
/// submission needs to construct an independent reference challenge.
#[derive(serde::Serialize)]
pub(crate) struct Theorem<'a> {
    pub target: String,
    pub modules: Vec<String>,
    pub draft: &'a str,
    pub name: String,
}

impl Theorem<'_> {
    pub fn source(&self) -> Result<String> {
        let imports = imports(self.modules.iter().map(|s| Ok(s.as_str())), true)?;
        let head = proof_head(&imports, &self.name, &self.target)?;
        Ok(proof_source(&head, self.draft))
    }
}
fn imports<'a>(modules: impl Iterator<Item = Result<&'a str>>, separate: bool) -> Result<String> {
    let mut imports = String::new();
    for module in modules {
        let module = module?;
        ensure!(identifier(module), "Invalid Lean module name {module:?}");
        imports.push_str(&format!("import {module}\n"));
    }
    if separate && !imports.is_empty() {
        imports.push('\n');
    }
    Ok(imports)
}

fn proof_head(imports: &str, name: &str, target: &str) -> Result<String> {
    ensure!(
        !target.trim().is_empty(),
        "A target must be a non-empty proposition"
    );
    ensure!(identifier(name), "Invalid Lean theorem name {name:?}");
    let signature = theorem_signature(name, target);
    Ok(format!(
        "{imports}set_option autoImplicit false in\n{signature} := by\n"
    ))
}

fn proof_source(head: &str, draft: &str) -> String {
    format!("{head}{}\n", indent(draft))
}

/// Compare displayed diagnostics only. A goal disappearing from the output
/// (e.g. after a syntax error) is never evidence that it has been proved.
pub(crate) fn diagnostic_delta(job: &str, previous: &Value, current: &Value) -> Value {
    fn messages(rows: &Value) -> impl Iterator<Item = &str> {
        rows.as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| d.as_str().or_else(|| d["text"].as_str()))
    }
    // Distinct obligations can render identically. Match each at most once.
    let mut unmatched = HashMap::new();
    for goal in messages(&previous["goals"]) {
        *unmatched.entry(goal).or_insert(0usize) += 1;
    }
    let before = unmatched.values().sum::<usize>();
    let mut added = 0;
    for goal in messages(&current["goals"]) {
        if let Some(n) = unmatched.get_mut(goal).filter(|n| **n > 0) {
            *n -= 1;
        } else {
            added += 1;
        }
    }
    let removed = unmatched.values().sum::<usize>();
    let known: HashSet<_> = messages(&previous["errors"]).collect();
    let errors = messages(&current["errors"]);
    let mut delta = json!({
        "previousJob": job,
        "previousGoals": before,
        "remainingGoals": before - removed + added,
        "addedGoals": added,
        "removedGoals": removed,
        "repeatedErrors": errors.filter(|e| known.contains(e)).count()
    });
    if let Some(error) = messages(&current["errors"]).find(|e| !known.contains(e)) {
        let excerpt: String = error.chars().take(256).collect();
        if excerpt.len() < error.len() {
            delta["truncated"] = json!(true);
        }
        delta["firstNewError"] = json!(excerpt);
    }
    delta
}

/// The runtime serializes checks per worker. Failed, cancelled and superseded
/// jobs drop their compiler before another request can reuse that process.
#[derive(Default)]
pub struct Lean {
    warm: Option<Worker>,
}

impl Lean {
    /// Check a statement, declaration or proof in a trusted project.
    ///
    /// # Errors
    ///
    /// Invalid requests, cancellation, timeouts and worker failures return
    /// errors. Lean diagnostics and outstanding goals are part of the result.
    pub fn check(&mut self, project: &Path, request: &Value, cancel: &AtomicBool) -> Result<Value> {
        self.check_with_ready(project, request, cancel, None, || Ok(()))
    }

    pub(crate) fn check_with_ready(
        &mut self,
        project: &Path,
        request: &Value,
        cancel: &AtomicBool,
        queued_environment: Option<&str>,
        ready: impl FnOnce() -> Result<()>,
    ) -> Result<Value> {
        let started = Instant::now();
        let timeout = match request.get("timeoutMs") {
            Some(ms) => ms.as_u64().context("Lean timeoutMs must be an integer")?,
            None => DEFAULT_TIME,
        };
        ensure!(
            (1..=MAX_TIME).contains(&timeout),
            "Lean timeout must be between 1 ms and 24 hours"
        );
        // Explicit limits cover the entire job. Otherwise a cold verifier and
        // the independent replay each have their own bounded clock.
        let fixed = request
            .get("timeoutMs")
            .map(|_| started + Duration::from_millis(timeout));
        let phase = |name| Deadline {
            cancel,
            phase: crate::process::Phase::Lean(name),
            end: fixed.unwrap_or_else(|| Instant::now() + Duration::from_millis(timeout)),
        };
        let mut deadline = phase("startup");
        deadline.check()?;
        let mode = match text_field(request, "mode")? {
            None | Some("check" | "interactive" | "development") => Mode::Check,
            Some("certify") => Mode::Certify,
            Some(_) => anyhow::bail!("Unknown Lean mode"),
        };
        let certify = mode == Mode::Certify;
        let mut plan = Plan::new(request, certify)?;
        let identify = |clock: &Deadline| project::fingerprint_with(project, || clock.check());
        let key = identify(&deadline)?;
        // This scan guards both the queued inputs and reuse of a warm process.
        ensure!(
            queued_environment.is_none_or(|expected| expected == key),
            "Lean project changed while queued"
        );
        let mut worker = match self
            .warm
            .take()
            .filter(|_| !certify)
            .and_then(|w| w.reuse(project, &key))
        {
            Some(worker) => worker,
            None => Worker::start(project, key.clone(), &deadline)?,
        };
        deadline.check()?;
        ready()?;
        deadline = phase("elaboration");
        let mut result = worker.submit(plan.payload.take(), &deadline)?;
        let expected = plan.annotate(&mut result)?;
        project::check_version(
            &worker.compiler.toolchain,
            result["leanVersion"]
                .as_str()
                .context("Missing Lean version")?,
        )?;
        if matches!(plan.subject, Subject::Statement) {
            result["statementOnly"] = json!(true);
        }
        let verdict = plan.verdict(&result)?;
        result["status"] = json!(verdict);
        if matches!(verdict, Verdict::Checked | Verdict::Valid) {
            if plan.audit == Audit::Objective {
                let identity = result
                    .as_object_mut()
                    .and_then(|row| row.remove("objective"))
                    .filter(|identity| identity.as_array().is_some_and(|rows| !rows.is_empty()))
                    .context("Missing elaborated Lean objective")?;
                result["objectiveHash"] = json!(digest(serde_json::to_vec(&identity)?));
            }
            let source = result["source"]
                .as_str()
                .context("Missing checked source")?;
            let used = result["axioms"].as_array().context("Missing axiom audit")?;
            ensure!(
                used.iter().all(|a| matches!(
                    a.as_str(),
                    Some("Quot.sound" | "Classical.choice" | "propext")
                )),
                "Unapproved axiom in Lean input"
            );
            if certify {
                deadline.check()?;
                deadline = phase("fresh replay");
                worker.replay(source, &deadline)?;
            }
            if let Subject::Proof(name) = plan.subject {
                let expected = expected
                    .as_str()
                    .filter(|e| !e.is_empty())
                    .context("Missing reference statement")?;
                ensure!(
                    result["exports"].as_array().is_some_and(|exports| exports
                        .iter()
                        .any(|e| e["name"] == name && e["kind"] == "theorem")),
                    "Target theorem is missing from the draft"
                );
                let receipt = Receipt {
                    identity: ProofIdentity {
                        source_hash: &digest(source),
                        target_hash: &digest(expected),
                        theorem: &name,
                        environment: &key,
                        objective_hash: if plan.audit == Audit::Objective {
                            result["objectiveHash"].as_str()
                        } else {
                            None
                        },
                    },
                    mode,
                    axioms: used,
                    lean_version: result["leanVersion"]
                        .as_str()
                        .context("Missing Lean version")?,
                    toolchain: &worker.compiler.toolchain,
                    kernel_replay: true,
                    fresh_replay: certify,
                    import_check: result.get("importCheck"),
                };
                let verification = serde_json::to_value(receipt)?;
                result
                    .as_object_mut()
                    .context("Missing verifier response")?
                    .remove("importCheck");
                result["verification"] = verification;
                if certify && request["palomar"] == true {
                    result["challenge"] = json!(expected);
                }
            }
        }
        deadline.check()?;
        ensure!(
            identify(&deadline)? == key,
            "Lean project changed during elaboration. Recheck the current revision."
        );
        result["mode"] = json!(mode);
        result["environment"] = json!(key);
        result["elapsedMs"] = json!(started.elapsed().as_millis());
        deadline.check()?;
        if !certify {
            self.warm = Some(worker)
        }
        Ok(result)
    }
}
