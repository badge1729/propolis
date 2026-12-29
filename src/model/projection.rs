//! Derive live status from revisions, dependencies and the current service's jobs.
use super::{Graph, Record};
use crate::store::Store;
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::collections::HashMap;

impl Graph {
    /// Only the requested record and its direct proofs need result payloads.
    /// The graph already encodes transitive staleness.
    pub fn row(&self, db: &Store, epoch: &str, env: &str, id: &str) -> Result<Value> {
        let subject = self.get(id)?;
        let records = if subject.is_goal() {
            self.records.as_slice()
        } else {
            &[]
        };
        let proofs = records
            .iter()
            .filter(|r| r.kind == "proof" && r.target().is_some_and(|l| l.id == id));
        self.project(db, epoch, env, std::iter::once(subject).chain(proofs))?
            .into_iter()
            .next()
            .context("Missing record")
    }

    pub fn enrich(&self, db: &Store, epoch: &str, env: &str) -> Result<Vec<Value>> {
        self.project(db, epoch, env, &self.records)
    }

    fn project<'a>(
        &self,
        db: &Store,
        epoch: &str,
        env: &str,
        selected: impl IntoIterator<Item = &'a Record>,
    ) -> Result<Vec<Value>> {
        let mut rows = Vec::new();
        let mut solved: HashMap<&str, Vec<(&str, &str)>> = HashMap::new();
        for r in selected {
            let mut v = r.unchecked()?;
            if let Some(result) = &r.legacy_result {
                v["result"] = result.clone();
                v["status"] = result["status"].clone();
            }
            if r.kind == "problem" {
                v["pinned"] = json!(db.sealed(r)?);
            }
            if self.stale.contains(&r.id) {
                v["stale"] = json!(true);
                v["status"] = json!("stale");
                v["changedInputs"] = json!(
                    r.live_inputs()
                        .filter(|l| self.stale.contains(&l.id)
                            || !self.get(&l.id).is_ok_and(|n| n.version == l.version))
                        .collect::<Vec<_>>()
                );
                rows.push(v);
                continue;
            }
            if r.is_lean() || r.kind == "experiment" {
                r.apply_job(db, epoch, env, &mut v)?;
            }
            if r.kind == "proof" && v["check"]["status"] == "checked" {
                let link = r.target().context("Proof without target")?;
                let conditional = r.refs("requires").next().is_some();
                let verdict = if conditional {
                    "conditional"
                } else if link.rel == "refutes" {
                    "refuted"
                } else {
                    "replayed"
                };
                let receipt = &mut v["check"]["verification"];
                receipt["root"] = json!(!conditional && link.id == r.root);
                receipt["target"] = json!(link.id);
                receipt["direction"] = json!(link.rel);
                if !conditional {
                    solved.entry(&link.id).or_default().push((&r.id, verdict));
                }
                v["status"] = json!(verdict);
            }
            rows.push(v)
        }
        for v in &mut rows {
            if let Some(proofs) = solved.get(v["id"].as_str().context("Missing record ID")?)
                && let Some((_, verdict)) = proofs.first()
            {
                v["status"] = json!(if proofs.iter().all(|(_, s)| s == verdict) {
                    *verdict
                } else {
                    "conflict"
                });
                v["proofs"] = json!(proofs.iter().map(|(id, _)| id).collect::<Vec<_>>());
            }
        }
        Ok(rows)
    }
}
impl Record {
    fn apply_job(&self, db: &Store, epoch: &str, env: &str, v: &mut Value) -> Result<()> {
        let Some(j) = db.latest(self)? else {
            return Ok(());
        };
        let program = self.kind == "experiment";
        if !program && (j["epoch"] != epoch || j["environment"] != env) {
            v["previouslyChecked"] = json!(j["outcome"] == "checked");
            return Ok(());
        }
        v["job"] = j;
        let j = &v["job"];
        let status = j["status"].as_str().context("Missing job status")?;
        if crate::store::job_active(&j["status"]) {
            v["status"] = json!(if status == "queued" {
                "pending"
            } else {
                status
            });
            return Ok(());
        }
        let mut result =
            db.job(j["id"].as_str().context("Missing job ID")?, false)?["result"].take();
        if self.is_goal() {
            // A valid proposition can still be false.
            v["validation"] = result["status"].clone();
        } else {
            v["status"] = result["status"].clone();
        }
        if program {
            v["result"] = result;
            return Ok(());
        }
        if self.kind == "proof" && result["status"] == "checked" {
            // Preserve a stronger receipt only for identical inputs, theorem,
            // environment and service lifetime. Keep the latest diagnostics.
            if result["verification"]["freshReplay"] != true
                && let Some(cert) = db.certificate(self, epoch, env)?
            {
                let receipt = &cert["result"]["verification"];
                if receipt["freshReplay"] == true
                    && ["sourceHash", "targetHash", "theorem", "environment"]
                        .iter()
                        .all(|k| {
                            receipt[*k].is_string() && receipt[*k] == result["verification"][*k]
                        })
                {
                    result["verification"] = receipt.clone();
                    result["certificateJob"] = cert["id"].clone();
                }
            }
            v["certified"] = json!(result["verification"]["freshReplay"] == true);
        }
        v["check"] = result;
        Ok(())
    }
}
