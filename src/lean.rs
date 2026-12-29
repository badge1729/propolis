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
pub use project::fingerprint;
use regex::Regex;
use serde_json::{Value, json};
pub use setup::setup;
use std::{
    collections::HashMap,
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

struct Plan {
    pins: Vec<Value>,
    payload: Value,
    local: String,
    name: Option<String>,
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
                let identity = (revision, version, src);
                if let Some(old) = seen.insert(id, identity) {
                    ensure!(old == identity, "Conflicting Lean inputs for {id}");
                    continue;
                }
                let mut origin = json!({"id":id,"revision":revision});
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
        let mut imports = String::new();
        for module in array(request, "modules")? {
            let module = module.as_str().context("Expected a Lean module name")?;
            ensure!(identifier(module), "Invalid Lean module name {module:?}");
            imports.push_str(&format!("import {module}\n"));
        }
        let mut payload = json!({});
        let (name, local) = if statement_only {
            let target = target.context("Missing Lean target")?;
            // A definition of type Prop gives Lean a term to elaborate and
            // audit, without assuming the proposition or fabricating a proof.
            let probe = format!("PropolisStatement_{}", &digest(target)[..20]);
            payload["statement"] = json!(probe);
            payload["target"] = json!(target);
            payload["incremental"] = json!(!certify);
            let local = format!(
                "{imports}set_option autoImplicit false in\ndef {probe} : Prop := (\n{target}\n)"
            );
            (None, local)
        } else if let Some(target) = target {
            ensure!(
                !target.trim().is_empty(),
                "A target must be a non-empty proposition"
            );
            let name = text_field(request, "name")?.unwrap_or("PropolisGoal");
            ensure!(identifier(name), "Invalid Lean theorem name {name:?}");
            // An unbound name in a fixed target must never introduce an
            // additional implicit hypothesis or type variable.
            let head = format!(
                "{imports}set_option autoImplicit false in\ntheorem {name} : (\n{target}\n) := by\n"
            );
            let mut challenge = pieces[..definitions].to_vec();
            challenge.push(Value::String(format!("{head}  sorry")));
            payload["challenge"] = Value::Array(challenge);
            payload["target"] = json!(target);
            payload["theorem"] = json!(name);
            payload["incremental"] = json!(!certify);
            let draft = text_field(request, "draft")?.unwrap_or_default();
            (Some(name.to_owned()), format!("{head}{}", indent(draft)))
        } else {
            let source = source.context("Missing Lean source or target")?;
            ensure!(!source.trim().is_empty(), "Empty Lean source");
            (None, format!("{imports}{source}"))
        };
        pieces.push(Value::String(local.clone()));
        payload["pieces"] = Value::Array(pieces);
        Ok(Self {
            pins,
            payload,
            local,
            name,
        })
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
        for key in ["errors", "warnings", "gaps", "info", "exports"] {
            let Some(rows) = result[key].as_array_mut() else {
                continue;
            };
            for row in rows.iter_mut() {
                let Some(line) = row["line"].as_u64() else {
                    continue;
                };
                let Some(&[first, idx, base, _]) = origins
                    .iter()
                    .find(|&&[start, _, _, len]| line >= start && line - start < len)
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

/// Render a single declaration for reuse. This does not attest to its validity.
pub(crate) fn local_source(request: &Value) -> Result<String> {
    Ok(Plan::new(request, false)?.local)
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
        self.check_with_ready(project, request, cancel, || Ok(()))
    }

    pub(crate) fn check_with_ready(
        &mut self,
        project: &Path,
        request: &Value,
        cancel: &AtomicBool,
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
        let deadline = Deadline {
            cancel,
            end: started + Duration::from_millis(timeout),
        };
        deadline.check()?;
        let mode = text_field(request, "mode")?.unwrap_or("development");
        ensure!(
            matches!(mode, "interactive" | "development" | "certify"),
            "Unknown Lean mode"
        );
        let certify = mode == "certify";
        let mut plan = Plan::new(request, certify)?;
        let identify = || project::fingerprint_with(project, || deadline.check());
        let key = identify()?;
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
        let mut result = worker.submit(plan.payload.take(), &deadline)?;
        let expected = plan.annotate(&mut result)?;
        project::check_version(
            &worker.compiler.toolchain,
            result["leanVersion"]
                .as_str()
                .context("Missing Lean version")?,
        )?;
        if request["statementOnly"] == true {
            result["statementOnly"] = json!(true);
        }
        if result["status"] == "checked" || result["status"] == "valid" {
            ensure!(result["kernelReplay"] == true, "Missing kernel replay");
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
            ensure!(
                result["errors"] == json!([]) && result["gaps"] == json!([]),
                "Incomplete Lean input"
            );
            if certify {
                worker.replay(source, &deadline)?;
            }
            if let Some(name) = plan.name {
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
                result["verification"] = json!({
                    "mode":mode,"theorem":name,"sourceHash":digest(source),
                    "targetHash":digest(expected),"axioms":used,"environment":key,
                    "leanVersion":result["leanVersion"],"toolchain":worker.compiler.toolchain,
                    "kernelReplay":true,"freshReplay":certify
                });
            }
        }
        deadline.check()?;
        ensure!(
            identify()? == key,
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
