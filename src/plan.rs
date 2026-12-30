//! Convert a pinned dependency graph into a single reproducible job.
//! Conditional proofs prove an implication. Open premises never become axioms.
use crate::{Kind, Record, lean, model::Graph, store::Store};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

impl Record {
    /// Verification and exact reads share the order of premises and the
    /// scope of negation. The caller selects live or historical claims.
    pub(crate) fn proposition_with<S: AsRef<str>>(
        &self,
        mut formal: impl FnMut(&crate::Link) -> Result<S>,
    ) -> Result<String> {
        let link = self.target().context("Expected a proof")?;
        let mut target = String::new();
        for p in self.refs("requires") {
            target.push_str("(\n");
            target.push_str(formal(p)?.as_ref());
            target.push_str("\n) →\n");
        }
        let goal = formal(link)?;
        if link.rel == "refutes" {
            target.push_str("¬ (\n");
            target.push_str(goal.as_ref());
            target.push_str("\n)");
        } else {
            target.push_str(goal.as_ref());
        }
        Ok(target)
    }
}

#[derive(serde::Serialize)]
struct SourcePin {
    root: String,
    id: String,
    revision: i64,
    version: i64,
    content: String,
}

impl Graph {
    pub(crate) fn proposition(&self, r: &Record) -> Result<String> {
        r.proposition_with(|p| Ok(self.current_input(p)?.formal.as_str()))
    }
    fn statement<'a>(&self, r: &'a Record) -> Result<lean::Theorem<'a>> {
        let target = self.proposition(r)?;
        let goal = self.current_input(r.target().context("Expected a proof")?)?;
        let mut modules = goal.modules.clone();
        for p in r.refs("requires") {
            for module in &self.current_input(p)?.modules {
                if !modules.contains(module) {
                    modules.push(module.clone())
                }
            }
        }
        Ok(lean::Theorem {
            target,
            modules,
            draft: &r.content,
            name: r.lean_name(),
        })
    }
    fn donors(
        &self,
        db: &Store,
        r: &Record,
        visited: &mut HashMap<String, i64>,
        out: &mut Vec<SourcePin>,
    ) -> Result<()> {
        // Visit each declaration after its ordered inputs. Keep the current
        // path separate from completed nodes so diamonds share a declaration
        // and cycles are rejected without a recursion limit.
        let mut active = HashSet::new();
        let mut stack = vec![(Cow::Borrowed(r), false, 0)];
        while let Some((node, pinned, next)) = stack.last_mut() {
            if *next == 0 {
                if let Some(version) = visited.get(&node.id) {
                    ensure!(
                        *version == node.version,
                        "Conflicting versions of {} in Lean inputs ({version} and {})",
                        node.id,
                        node.version
                    );
                    stack.pop();
                    continue;
                }
                ensure!(
                    active.insert(node.id.clone()),
                    "Circular Lean dependency involving {}",
                    node.id
                );
            }
            if let Some(link) = node.links.get(*next) {
                *next += 1;
                if link.rel == "uses" || link.is_claim() {
                    // An objective owns its entire frozen definition chain.
                    let frozen = *pinned || node.frozen_input(link);
                    let input = if frozen {
                        Cow::Owned(link.frozen_definition(db, &node.root)?)
                    } else {
                        Cow::Borrowed(self.current_input(link)?)
                    };
                    stack.push((input, frozen, 0));
                }
                continue;
            }
            active.remove(&node.id);
            visited.insert(node.id.clone(), node.version);
            if !node.is_goal() {
                let source = match node.kind {
                    Kind::Definition => node.content.clone(),
                    Kind::Proof => self.statement(node)?.source()?,
                    _ => anyhow::bail!("Non-Lean dependency {}", node.id),
                };
                out.push(SourcePin {
                    root: node.root.clone(),
                    id: node.id.clone(),
                    revision: node.revision,
                    version: node.version,
                    content: source,
                });
            }
            stack.pop();
        }
        Ok(())
    }

    pub fn program(
        &self,
        db: &Store,
        r: &Record,
        timeout_ms: Option<u64>,
        output_limit: u64,
    ) -> Result<Value> {
        ensure!(r.kind == Kind::Program, "Only a program can run");
        let mut inputs = Vec::new();
        for link in r.refs("input") {
            // Only read the pinned parent and its result. No other proof,
            // job or graph projection participates in program input.
            let head = self.current_input(link)?;
            let snapshot;
            let parent = if head.revision == link.revision {
                head
            } else {
                snapshot = db.record(&r.root, &link.id, link.revision)?;
                &snapshot
            };
            ensure!(
                parent.version == link.version,
                "Experiment input version mismatch"
            );
            let result = if parent.kind == Kind::Program {
                let mut job = db.latest_result(parent)?.context("Missing input job")?;
                ensure!(
                    job["outcome"] == "finished" && job["result"]["status"] == "finished",
                    "Experiment {} has no completed result",
                    link.id
                );
                job["result"].take()
            } else {
                Value::Null
            };
            let mut input = json!({
                "root":r.root,"id":link.id,"revision":link.revision,"version":link.version,
                "kind":parent.kind.as_str(),"content":parent.effective_content(),"formal":parent.formal,
                "scope":parent.scope
            });
            input["result"] = result;
            if inputs.is_empty()
                && let Some(case) = &r.witness
            {
                input["witness"] = case.clone();
                input["testScope"] = json!(r.scope);
            }
            inputs.push(input);
        }
        let mut spec = json!({
            "language":r.language,"source":r.content,
            "timeoutMs":timeout_ms.unwrap_or(crate::experiment::DEFAULT_TIME),
            "outputLimit":output_limit
        });
        spec["inputs"] = Value::Array(inputs);
        // Scope belongs to the submitted experiment, even for scratch work
        // with no saved record. A witness is already in the first input.
        if !r.scope.is_empty() {
            spec["scope"] = json!(r.scope);
        }
        Ok(spec)
    }

    pub fn plan(
        &self,
        db: &Store,
        r: &Record,
        timeout_ms: Option<u64>,
        mode: lean::Mode,
    ) -> Result<Value> {
        ensure!(r.is_lean(), "Check a statement, proof or Lean document");
        let mut visited = HashMap::new();
        let mut include = |record: &Record, sources: &mut Vec<SourcePin>| {
            self.donors(db, record, &mut visited, sources)
        };
        let mut defs = vec![];
        let mut helpers = vec![];
        let mut spec = if r.is_goal() {
            ensure!(
                !r.formal.trim().is_empty(),
                "Set a formal proposition on {} first",
                r.id
            );
            include(r, &mut defs)?;
            json!({"target":r.formal,"modules":r.modules,"statementOnly":true})
        } else if r.kind == Kind::Proof {
            for l in r.links.iter().filter(|l| l.is_claim()) {
                include(self.current_input(l)?, &mut defs)?;
            }
            let mut proof = serde_json::to_value(self.statement(r)?)?;
            if let Some(goal) = r.objective_target() {
                proof["objective"] = json!(goal.rel);
            }
            proof
        } else {
            json!({"source":r.content})
        };
        if !r.is_goal() {
            for l in r.refs("uses") {
                include(self.current_input(l)?, &mut helpers)?;
            }
        }
        spec["mode"] = json!(mode);
        spec["definitions"] = serde_json::to_value(defs)?;
        spec["helpers"] = serde_json::to_value(helpers)?;
        if let Some(timeout) = timeout_ms {
            spec["timeoutMs"] = json!(timeout);
        }
        Ok(spec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Link;

    fn record(id: &str, kind: &str) -> Record {
        Record {
            id: id.into(),
            kind: kind.into(),
            root: "root".into(),
            revision: 1,
            version: 1,
            ..Record::default()
        }
    }

    fn pin(parent: &Record, rel: &str) -> Link {
        Link {
            id: parent.id.clone(),
            rel: rel.into(),
            revision: parent.revision,
            version: parent.version,
        }
    }

    #[test]
    fn deep_shared_helpers_are_emitted_once_in_dependency_order() -> Result<()> {
        let db = Store::open(std::path::Path::new("."), true)?;
        let mut claim = record("@1", "statement");
        claim.formal = "True".into();
        let mut nodes = vec![claim];
        for i in 2..=2050 {
            let mut proof = record(&format!("@{i}"), "proof");
            proof.links.push(pin(&nodes[0], "proves"));
            proof.content = if i == 2 {
                "trivial".into()
            } else {
                proof.links.push(pin(&nodes[i - 2], "uses"));
                format!("exact Propolis_p{}", i - 1)
            };
            nodes.push(proof);
        }
        let mut last = nodes.pop().unwrap();
        last.links.push(pin(&nodes[1], "uses"));
        let graph = Graph::new(nodes);
        let plan = graph.plan(&db, &last, None, lean::Mode::Check)?;
        assert!(plan.get("timeoutMs").is_none());
        let timed = graph.plan(&db, &last, Some(50), lean::Mode::Check)?;
        assert_eq!(timed["timeoutMs"], 50);
        let helpers = plan["helpers"].as_array().unwrap();
        assert_eq!(helpers.len(), 2048);
        for (index, helper) in helpers.iter().enumerate() {
            assert_eq!(helper["id"], format!("@{}", index + 2));
        }
        // Even a malformed historical graph must terminate.
        let mut nodes = graph.records;
        nodes[1].links.push(pin(&last, "uses"));
        nodes.push(last.clone());
        let broken = Graph::new(nodes);
        let err = broken
            .plan(&db, &last, None, lean::Mode::Check)
            .unwrap_err();
        assert!(err.to_string().contains("Circular Lean dependency"));
        Ok(())
    }

    #[test]
    fn fixed_statement_keeps_transitive_definitions_and_rejects_mixed_versions() -> Result<()> {
        let db = Store::open(std::path::Path::new("."), true)?;
        let mut base = record("@1", "definition");
        base.content = "def a := 1".into();
        let mut derived = record("@2", "definition");
        derived.content = "def b := a".into();
        derived.links.push(pin(&base, "uses"));
        let mut objective = record("root", "problem");
        objective.formal = "b = 1".into();
        objective.modules.push("Std".into());
        objective.links.push(pin(&derived, "uses"));
        for input in [&base, &derived, &objective] {
            db.append(input, "create")?;
        }
        base.revision = 2;
        base.version = 2;
        base.content = "def a := 2".into();
        db.append(&base, "edit")?;
        let graph = Graph::new(db.heads("root")?);
        let plan = |r: &Record| graph.plan(&db, r, None, lean::Mode::Check);
        let spec = plan(&objective)?;
        assert_eq!(spec["statementOnly"], true);
        assert_eq!(spec["modules"], json!(["Std"]));
        assert_eq!(spec["target"], "b = 1");
        assert_eq!(spec["definitions"][0]["content"], "def a := 1");
        assert_eq!(spec["definitions"][1]["content"], "def b := a");
        assert_eq!(spec["helpers"], json!([]));

        let mut proof = record("@3", "proof");
        proof.links.push(pin(&objective, "proves"));
        assert_eq!(plan(&proof)?["definitions"], spec["definitions"]);
        assert_eq!(plan(&proof)?["objective"], "proves");
        proof.links[0].rel = "refutes".into();
        assert_eq!(plan(&proof)?["objective"], "refutes");
        proof.links.push(pin(&base, "uses"));
        assert!(
            plan(&proof)
                .unwrap_err()
                .to_string()
                .contains("Conflicting versions")
        );
        Ok(())
    }
}
