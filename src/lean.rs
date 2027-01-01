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
pub(crate) use process::MAX_RESPONSE;
use process::{Deadline, Worker};
pub(crate) use project::{
    Compiler, Observations, check_version, dependencies, fingerprint_for, manifest,
    official_release,
};
pub use project::{fingerprint, toolchain};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub use setup::{probe, setup};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::{LazyLock, atomic::AtomicBool},
    time::{Duration, Instant},
};

pub(crate) const EXTERNAL_IMPORTS: &str =
    "Trusted installation, Lake packages and LEAN_PATH. External contents are unverified.";
pub(crate) const DEFAULT_TIME: u64 = 120_000;
pub(crate) const MAX_TIME: u64 = 24 * 60 * 60 * 1000;
const WORKER: &str = include_str!("../lean/Verify.lean");
static NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A[\p{L}_][\p{L}\p{M}\p{N}_']*(?:\.[\p{L}_][\p{L}\p{M}\p{N}_']*)*\z").unwrap()
});

pub(crate) fn identifier(name: &str) -> bool {
    NAME.is_match(name)
}

// Decode the persisted worker request before planning. Borrow the source
// strings so checking a large proof does not copy the whole assembly.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Submission<'a> {
    pub mode: Option<Mode>,
    pub target: Option<&'a str>,
    pub source: Option<&'a str>,
    pub name: Option<&'a str>,
    pub objective: Option<&'a str>,
    pub draft: Option<&'a str>,
    #[serde(default)]
    pub statement_only: bool,
    #[serde(default)]
    pub scratch: bool,
    #[serde(default)]
    pub pin: bool,
    #[serde(default)]
    pub palomar: bool,
    #[serde(default)]
    pub definitions: Vec<Dependency<'a>>,
    #[serde(default)]
    pub helpers: Vec<Dependency<'a>>,
    #[serde(default)]
    pub modules: Vec<&'a str>,
    pub references: Option<Vec<crate::plan::HelperTarget>>,
}

impl<'a> Submission<'a> {
    // The current plan owns sources while a persisted submission borrows
    // them. Compare the same ordered inputs without copying either payload.
    pub(crate) fn matches_inputs<M, D>(
        &self,
        target: &str,
        modules: &[M],
        definitions: &[D],
        helpers: &[D],
    ) -> bool
    where
        M: AsRef<str>,
        Dependency<'a>: PartialEq<D>,
    {
        self.target == Some(target)
            && modules
                .iter()
                .map(AsRef::as_ref)
                .eq(self.modules.iter().copied())
            && self.definitions.as_slice() == definitions
            && self.helpers.as_slice() == helpers
    }
}

#[derive(Deserialize, PartialEq)]
pub(crate) struct Dependency<'a> {
    pub id: &'a str,
    pub revision: u64,
    pub version: Option<u64>,
    pub root: Option<&'a str>,
    pub content: &'a str,
}

#[derive(Serialize)]
struct Origin {
    id: String,
    revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    root: Option<String>,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mode {
    #[serde(alias = "development", alias = "interactive")]
    Check,
    Certify,
}

/// Only these fields identify the checked theorem across independent runs.
/// Diagnostic output, timing and job identity may legitimately differ.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProofIdentity {
    pub source_hash: String,
    pub target_hash: String,
    pub theorem: String,
    pub environment: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objective_hash: Option<String>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Receipt<'a> {
    #[serde(flatten)]
    identity: ProofIdentity,
    mode: Mode,
    axioms: &'a [&'a str],
    lean_version: &'a str,
    toolchain: &'a str,
    compiler_sha256: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    manifest_sha256: Option<String>,
    external_imports: &'static str,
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
    pins: Vec<Origin>,
    palomar: bool,
    helper_targets: HashMap<String, String>,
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

// Live checks and saved receipts make the same claims about assumptions
// and the coverage of Lean's compiled import audit.
pub(crate) fn checked_axioms(value: &Value) -> Result<Vec<&str>> {
    let axioms = Vec::<&str>::deserialize(value).context("Missing Lean axiom audit")?;
    ensure!(
        axioms
            .iter()
            .all(|a| matches!(*a, "Quot.sound" | "Classical.choice" | "propext")),
        "Unapproved axiom in Lean input"
    );
    Ok(axioms)
}

pub(crate) fn check_imports(value: &Value) -> Result<()> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ImportAudit<'a> {
        scope: &'a str,
        rebuilt_from_source: bool,
        project_modules: u64,
        source_times_checked: u64,
        source_hashes_checked: u64,
    }
    let audit = ImportAudit::deserialize(value).context("Missing Lean import audit")?;
    ensure!(
        audit.scope == "compiledImports"
            && !audit.rebuilt_from_source
            && audit.source_hashes_checked <= audit.source_times_checked
            && audit.source_times_checked <= audit.project_modules,
        "Inconsistent Lean import audit"
    );
    Ok(())
}

impl Plan {
    fn new(request: &Value, certify: bool) -> Result<Self> {
        let input = Submission::deserialize(request).context("Invalid Lean request")?;
        let Submission {
            target,
            source,
            statement_only,
            ..
        } = input;
        ensure!(
            target.is_none() || source.is_none(),
            "Specify a Lean target or a standalone source"
        );
        ensure!(
            [target, source, input.name, input.draft, input.objective]
                .into_iter()
                .flatten()
                .all(|s| !s.contains('\0')),
            "NUL byte in Lean request"
        );
        let mut pins = Vec::new();
        let mut seen = HashMap::new();
        let mut pieces = Vec::new();
        let mut definitions = 0;
        for (is_helper, entries) in [(false, input.definitions), (true, input.helpers)] {
            if statement_only && is_helper {
                break;
            }
            for Dependency {
                id,
                content,
                root,
                revision,
                version,
            } in entries
            {
                ensure!(
                    !id.trim().is_empty()
                        && !id.contains('\0')
                        && !content.contains('\0')
                        && !root.is_some_and(|v| v.contains('\0')),
                    "Invalid Lean dependency"
                );
                ensure!(
                    revision > 0 && version != Some(0),
                    "Invalid revision for Lean input {id}"
                );
                let identity = (root, revision, version, content);
                if let Some(old) = seen.insert(id, identity) {
                    ensure!(old == identity, "Conflicting Lean inputs for {id}");
                    continue;
                }
                pins.push(Origin {
                    id: id.into(),
                    revision,
                    version,
                    root: root.map(str::to_owned),
                });
                pieces.push(Value::String(content.into()));
            }
            if !is_helper {
                definitions = pieces.len();
            }
        }
        let imports = imports(input.modules.into_iter().map(Ok), target.is_some())?;
        let mut payload = json!({});
        let mut helper_targets = HashMap::new();
        if let Some(references) = input.references {
            for item in &references {
                ensure!(
                    certify
                        && seen.contains_key(item.id.as_str())
                        && helper_targets
                            .insert(item.id.clone(), item.name.clone())
                            .is_none(),
                    "Invalid batch helper {}",
                    item.id
                );
            }
            payload["references"] = serde_json::to_value(references)?;
        }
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
            let name = input.name.unwrap_or("PropolisGoal");
            let mut head = proof_head(&imports, name, target)?;
            // Both references share the definition prefix, never the helpers
            // or the draft. Send each source once, after deduplication.
            payload["definitionCount"] = json!(definitions);
            if input.palomar {
                // Retain the original import visibility for the objective seal.
                payload["original"] = Value::String(format!("{head}  sorry\n"));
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
            payload["challenge"] = Value::String(format!("{head}  sorry\n"));
            payload["target"] = json!(target);
            payload["theorem"] = json!(name);
            let draft = input.draft.unwrap_or_default();
            (Subject::Proof(name.to_owned()), proof_source(&head, draft))
        } else {
            let source = source.context("Missing Lean source or target")?;
            ensure!(!source.trim().is_empty(), "Empty Lean source");
            (Subject::Declaration, format!("{imports}{source}"))
        };
        let direction = match &subject {
            _ if input.scratch => None,
            Subject::Statement if input.pin => Some("statement"),
            Subject::Proof(_) => match input.objective {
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
            helper_targets,
            palomar: input.palomar,
            payload,
            local,
            subject,
            audit,
        })
    }

    // The worker reports evidence. Classify it once against the submitted
    // subject. Conflicting evidence means the verifier itself failed.
    fn verdict(&self, result: &Value) -> Result<Verdict> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Evidence {
            errors: Vec<serde::de::IgnoredAny>,
            gaps: Vec<serde::de::IgnoredAny>,
            kernel_replay: bool,
        }
        let evidence = Evidence::deserialize(result).context("Invalid Lean replay evidence")?;
        let statement = matches!(self.subject, Subject::Statement);
        let complete = evidence.errors.is_empty() && evidence.gaps.is_empty();
        ensure!(
            evidence.kernel_replay == complete,
            "Inconsistent Lean kernel replay"
        );
        if !complete {
            return Ok(if statement || !evidence.errors.is_empty() {
                Verdict::Repair
            } else {
                Verdict::Open
            });
        }
        if self.audit != Audit::Ordinary {
            check_imports(&result["importCheck"])?;
        }
        Ok(if statement {
            Verdict::Valid
        } else {
            Verdict::Checked
        })
    }

    // An optional diagram must never change the proof verdict. Discard the
    // whole trace if any edge cannot be tied to this theorem's assembly.
    fn proof_trace(&self, raw: Value, subject_id: &str) -> Option<Value> {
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
            let consumer = if from == theorem {
                subject_id
            } else {
                self.pins[from].id.as_str()
            };
            edges.push(json!([consumer, self.pins[to].id]));
        }
        let inputs: Vec<_> = self
            .pins
            .iter()
            .zip(reached)
            .filter_map(|(pin, used)| used.then_some(pin))
            .collect();
        Some(json!({"inputs":inputs,"edges":edges,"complete":trace.complete}))
    }

    fn annotate(&mut self, result: &mut Value, subject_id: &str) -> Result<Value> {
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
        let replayed = fields.get("kernelReplay") == Some(&Value::Bool(true));
        if let Some(raw) = fields.remove("proofTrace")
            && matches!(self.subject, Subject::Proof(_))
            && replayed
            && let Some(trace) = self.proof_trace(raw, subject_id)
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
                    // Only the source map can attribute a theorem to a helper.
                    if key == "exports"
                        && row["kind"] == "theorem"
                        && self
                            .helper_targets
                            .get(&pin.id)
                            .is_some_and(|name| row["name"] == *name)
                    {
                        self.helper_targets.remove(&pin.id);
                    }
                    row["source"] = json!(pin.id);
                    row["revision"] = json!(pin.revision);
                }
            }
            if key == "exports" {
                rows.retain(|x| x["source"].is_null());
                rows.sort_by_key(|x| x["line"].as_u64());
            }
        }
        ensure!(
            !replayed || self.helper_targets.is_empty(),
            "Batch theorem missing from its pinned source"
        );
        result["reused"] = json!(self.pins);
        result["localSource"] = std::mem::take(&mut self.local).into();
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

pub(crate) fn require_theorem(result: &Value, name: &str) -> Result<()> {
    #[derive(Deserialize)]
    struct Declaration<'a> {
        name: &'a str,
        kind: &'a str,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Report<'a> {
        status: crate::store::Outcome,
        #[serde(default)]
        kernel_replay: bool,
        #[serde(default, borrow)]
        exports: Vec<Declaration<'a>>,
    }
    let report = Report::deserialize(result)?;
    ensure!(
        report.status == crate::store::Outcome::Checked && report.kernel_replay,
        "Lean did not verify the named theorem: {}",
        result["errors"]
    );
    ensure!(
        report
            .exports
            .iter()
            .any(|e| e.name == name && e.kind == "theorem"),
        "Target theorem is missing from the draft"
    );
    Ok(())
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
pub(crate) fn diagnostic_delta(
    job: &str,
    previous: &BTreeMap<String, Value>,
    current: &BTreeMap<String, Value>,
) -> Value {
    fn messages(rows: Option<&Value>) -> impl Iterator<Item = &str> {
        rows.and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|d| d.as_str().or_else(|| d["text"].as_str()))
    }
    // Distinct obligations can render identically. Match each at most once.
    let mut unmatched = HashMap::new();
    for goal in messages(previous.get("goals")) {
        *unmatched.entry(goal).or_insert(0usize) += 1;
    }
    let before = unmatched.values().sum::<usize>();
    let mut added = 0;
    for goal in messages(current.get("goals")) {
        if let Some(n) = unmatched.get_mut(goal).filter(|n| **n > 0) {
            *n -= 1;
        } else {
            added += 1;
        }
    }
    let removed = unmatched.values().sum::<usize>();
    let known: HashSet<_> = messages(previous.get("errors")).collect();
    let errors = messages(current.get("errors"));
    let mut delta = json!({
        "previousJob": job,
        "previousGoals": before,
        "remainingGoals": before - removed + added,
        "addedGoals": added,
        "removedGoals": removed,
        "repeatedErrors": errors.filter(|e| known.contains(e)).count()
    });
    if let Some(error) = messages(current.get("errors")).find(|e| !known.contains(e)) {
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
        self.check_with_ready(project, request, cancel, None, "", || Ok(()))
    }

    pub(crate) fn check_with_ready(
        &mut self,
        project: &Path,
        request: impl std::borrow::Borrow<Value>,
        cancel: &AtomicBool,
        queued_environment: Option<&str>,
        subject_id: &str,
        ready: impl FnOnce() -> Result<()>,
    ) -> Result<Value> {
        let started = Instant::now();
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Options {
            timeout_ms: Option<u64>,
            mode: Option<Mode>,
        }
        let options = Options::deserialize(request.borrow())?;
        let timeout = options.timeout_ms.unwrap_or(DEFAULT_TIME);
        ensure!(
            (1..=MAX_TIME).contains(&timeout),
            "Lean timeout must be between 1 ms and 24 hours"
        );
        // Explicit limits cover the entire job. Otherwise a cold verifier and
        // the independent replay each have their own bounded clock.
        let fixed = options
            .timeout_ms
            .map(|_| started + Duration::from_millis(timeout));
        let phase = |name| Deadline {
            cancel,
            phase: crate::process::Phase::Lean(name),
            end: fixed.unwrap_or_else(|| Instant::now() + Duration::from_millis(timeout)),
        };
        let mut deadline = phase("startup");
        deadline.check()?;
        let mode = options.mode.unwrap_or(Mode::Check);
        let certify = mode == Mode::Certify;
        // External imports are outside the project fingerprint. Never keep a
        // process alive if the next check cannot safely reuse it.
        let cacheable = !certify && std::env::var_os("LEAN_PATH").is_none();
        let mut plan = Plan::new(request.borrow(), certify)?;
        // Release the queue's copy of the sources before starting Lean.
        drop(request);
        let identify = |clock: &Deadline| project::fingerprint_with(project, || clock.check());
        let key = identify(&deadline).context("Reading Lean project inputs")?;
        // This scan guards both the queued inputs and reuse of a warm process.
        ensure!(
            queued_environment.is_none_or(|expected| expected == key),
            "Lean project changed while queued"
        );
        let mut worker = match self
            .warm
            .take()
            .filter(|_| cacheable)
            .and_then(|w| w.reuse(project, &key))
        {
            Some(worker) => worker,
            None => Worker::start(project, key.clone(), &deadline)?,
        };
        deadline.check()?;
        ready()?;
        deadline = phase("elaboration");
        let mut result = worker.submit(plan.payload.take(), &deadline)?;
        let reusable =
            result.as_object_mut().and_then(|r| r.remove("reusable")) == Some(Value::Bool(true));
        let expected = plan.annotate(&mut result, subject_id)?;
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Version<'a> {
            lean_version: &'a str,
        }
        let version = Version::deserialize(&result)?.lean_version.to_owned();
        check_version(&worker.compiler.toolchain, &version)?;
        if matches!(plan.subject, Subject::Statement) {
            result["statementOnly"] = json!(true);
        }
        let verdict = plan.verdict(&result)?;
        result["status"] = json!(verdict);
        if matches!(verdict, Verdict::Checked | Verdict::Valid) {
            let objective_hash = if plan.audit == Audit::Objective {
                let identity = result
                    .as_object_mut()
                    .and_then(|row| row.remove("objective"))
                    .filter(|identity| identity.as_array().is_some_and(|rows| !rows.is_empty()))
                    .context("Missing elaborated Lean objective")?;
                let hash = crate::json_digest(&identity)?;
                result["objectiveHash"] = json!(hash);
                Some(hash)
            } else {
                None
            };
            let source = result["source"]
                .as_str()
                .context("Missing checked Lean source")?;
            let axioms = checked_axioms(&result["axioms"])?;
            if certify {
                deadline.check()?;
                deadline = phase("fresh replay");
                worker.replay(source, &deadline)?;
                ensure!(
                    worker.compiler.unchanged(),
                    "Lean executable changed during certification"
                );
            }
            if let Subject::Proof(name) = plan.subject {
                let expected = expected
                    .as_str()
                    .filter(|e| !e.is_empty())
                    .context("Missing reference statement")?;
                require_theorem(&result, &name)?;
                let receipt = Receipt {
                    identity: ProofIdentity {
                        source_hash: digest(source),
                        target_hash: digest(expected),
                        theorem: name,
                        environment: key.clone(),
                        objective_hash,
                    },
                    mode,
                    axioms: &axioms,
                    lean_version: &version,
                    toolchain: &worker.compiler.toolchain,
                    compiler_sha256: &worker.compiler.compiler_sha256,
                    manifest_sha256: manifest(project)?.map(digest),
                    external_imports: EXTERNAL_IMPORTS,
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
                if certify && plan.palomar {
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
        if cacheable && reusable {
            self.warm = Some(worker)
        }
        Ok(result)
    }
}
