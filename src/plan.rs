//! Convert a pinned dependency graph into a single reproducible job.
//! Conditional proofs prove an implication. Open premises never become axioms.
use crate::{Record, lean, model::Graph, store::Store};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::HashMap;

impl Graph {
    fn statement(&self, r: &Record) -> Result<Value> {
        let link = r.target().context("Expected a proof")?;
        let goal = self.current_input(link)?;
        let mut modules = goal.modules.clone();
        let mut target = String::new();
        for p in r.refs("requires") {
            let req = self.current_input(p)?;
            for module in &req.modules {
                if !modules.contains(module) {
                    modules.push(module.clone())
                }
            }
            target.push_str(&format!("(\n{}\n) →\n", req.formal));
        }
        if link.rel == "refutes" {
            target.push_str(&format!("¬ (\n{}\n)", goal.formal))
        } else {
            target.push_str(&goal.formal)
        }
        Ok(json!({"target":target,"modules":modules,"draft":r.content,"name":r.lean_name()}))
    }
    fn donors(
        &self,
        db: &Store,
        r: &Record,
        pinned: bool,
        visited: &mut HashMap<String, i64>,
        out: &mut Vec<Value>,
        depth: usize,
    ) -> Result<()> {
        ensure!(depth < 256, "Too many nested Lean dependencies");
        if let Some(version) = visited.get(&r.id) {
            ensure!(
                *version == r.version,
                "Conflicting versions of {} in Lean inputs ({version} and {})",
                r.id,
                r.version
            );
            return Ok(());
        }
        // A fixed objective owns an immutable snapshot of its entire definition
        // chain. Other declarations follow their current, version-checked heads.
        for link in r.links.iter().filter(|l| l.rel == "uses" || l.is_claim()) {
            let frozen = pinned || r.frozen_input(link);
            let snapshot;
            let dependency = if frozen {
                snapshot = link.frozen_definition(db, &r.root)?;
                &snapshot
            } else {
                self.current_input(link)?
            };
            self.donors(db, dependency, frozen, visited, out, depth + 1)?;
        }
        visited.insert(r.id.clone(), r.version);
        if r.is_goal() {
            return Ok(());
        }
        ensure!(
            matches!(r.kind.as_str(), "definition" | "proof"),
            "Non-Lean dependency {}",
            r.id
        );
        let source = if r.kind == "definition" {
            r.content.clone()
        } else {
            lean::local_source(&self.statement(r)?)?
        };
        out.push(json!({"id":r.id,"revision":r.revision,"version":r.version,"content":source}));
        Ok(())
    }

    pub fn program(&self, db: &Store, r: &Record, q: &Value) -> Result<Value> {
        ensure!(r.kind == "experiment", "Only a program can run");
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
            let result = if parent.kind == "experiment" {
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
                "id":link.id,"revision":link.revision,"version":link.version,
                "kind":parent.kind,"content":parent.content,"formal":parent.formal,
                "scope":parent.scope
            });
            input["result"] = result;
            inputs.push(input);
        }
        let mut spec = json!({
            "language":r.language,"source":r.content,
            "timeoutMs":q["timeoutMs"].as_u64().unwrap_or(crate::experiment::DEFAULT_TIME),
            "outputLimit":q["outputLimit"].as_u64().unwrap_or(crate::experiment::DEFAULT_OUTPUT)
        });
        spec["inputs"] = Value::Array(inputs);
        Ok(spec)
    }

    pub fn plan(&self, db: &Store, r: &Record, q: &Value, mode: &str) -> Result<Value> {
        ensure!(r.is_lean(), "Check a statement, proof or Lean document");
        let mut visited = HashMap::new();
        let mut include = |record: &Record, sources: &mut Vec<Value>| {
            self.donors(db, record, false, &mut visited, sources, 0)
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
        } else if r.kind == "proof" {
            for l in r.links.iter().filter(|l| l.is_claim()) {
                include(self.current_input(l)?, &mut defs)?;
            }
            self.statement(r)?
        } else {
            json!({"source":r.content})
        };
        if !r.is_goal() {
            for l in r.refs("uses") {
                include(self.current_input(l)?, &mut helpers)?;
            }
        }
        spec["mode"] = json!(mode);
        spec["definitions"] = Value::Array(defs);
        spec["helpers"] = Value::Array(helpers);
        spec["timeoutMs"] = json!(q["timeoutMs"].as_u64().unwrap_or(lean::DEFAULT_TIME));
        Ok(spec)
    }
    pub fn discharge(
        &self,
        proof: &Record,
        q: &Value,
        db: &Store,
        epoch: &str,
        env: &str,
    ) -> Result<Value> {
        // Project only the selected proofs. Other programs and verification
        // attempts cannot contribute to this implication.
        let accepted = |r: &Record, status: &str| -> Result<bool> {
            Ok(self.row(db, epoch, env, &r.id)?["status"] == status)
        };
        ensure!(
            proof.kind == "proof" && accepted(proof, "conditional")?,
            "Check the conditional proof first"
        );
        let premises = q["with"]
            .as_array()
            .context("Supply an ordered list of proof IDs in with")?;
        ensure!(
            proof.refs("requires").count() == premises.len(),
            "Supply one proof for each premise, in order"
        );
        let conclusion = proof.target().context("Conditional proof has no target")?;
        let target = self.current_input(conclusion)?;
        let mut links = vec![
            json!({"rel":conclusion.rel,"id":target.id,"revision":target.revision}),
            json!({"rel":"uses","id":proof.id}),
        ];
        let mut content = format!("exact {}", proof.lean_name());
        for (premise, pin) in proof.refs("requires").zip(premises) {
            let other = self.current(pin.as_str().context("Expected proof ID")?)?;
            ensure!(
                other.kind == "proof"
                    && accepted(other, "replayed")?
                    && other
                        .target()
                        .is_some_and(|l| l.id == premise.id && l.rel == "proves"),
                "{} must prove {}",
                other.id,
                premise.id
            );
            links.push(json!({"id":other.id,"rel":"uses"}));
            content.push(' ');
            content.push_str(&other.lean_name());
        }
        let title = q["title"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| format!("Apply {}", proof.title));
        Ok(json!({"kind":"proof","content":content,"links":links,"title":title}))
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
        let plan = |r: &Record| graph.plan(&db, r, &json!({}), "development");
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
        proof.links.push(pin(&base, "uses"));
        assert!(
            plan(&proof)
                .unwrap_err()
                .to_string()
                .contains("Conflicting versions")
        );
        Ok(())
    }

    #[test]
    fn discharge_tracks_editorial_revisions_but_never_changes_the_target() -> Result<()> {
        let mut goal = record("root", "problem");
        goal.formal = "False".into();
        let mut proof = record("@1", "proof");
        proof.links.push(pin(&goal, "refutes"));
        let mut premise = record("@2", "statement");
        premise.formal = "True".into();
        proof.links.push(pin(&premise, "requires"));
        let mut helper = record("@3", "proof");
        helper.links.push(pin(&premise, "proves"));
        let db = Store::open(std::path::Path::new("."), true)?;
        // A different malformed proof has no bearing on the selected inputs.
        let unrelated = record("@4", "proof");
        for r in [&proof, &helper, &unrelated] {
            let mut job = json!({
                "id":r.id, "root":r.root, "subject":r.id, "lane":"lean",
                "revision":1, "version":1, "epoch":"epoch", "environment":"env", "status":"queued"
            });
            db.submit(&mut job, &json!({}))?;
            db.finish_job(&mut job, &json!({"status":"checked"}))?;
        }
        let request = json!({"with":[helper.id]});
        goal.revision = 2;
        let graph = Graph::new(vec![
            goal.clone(),
            premise.clone(),
            helper.clone(),
            proof.clone(),
            unrelated,
        ]);
        assert!(
            graph
                .discharge(&proof, &request, &db, "old", "env")
                .is_err()
        );
        assert!(
            graph
                .discharge(&proof, &request, &db, "epoch", "other")
                .is_err()
        );
        let spec = graph.discharge(&proof, &request, &db, "epoch", "env")?;
        assert_eq!(
            spec["links"][0],
            json!({"rel":"refutes","id":"root","revision":2})
        );
        goal.version = 2;
        assert!(
            Graph::new(vec![goal, premise, helper, proof.clone()])
                .discharge(&proof, &request, &db, "epoch", "env")
                .is_err()
        );
        Ok(())
    }
}
