//! Record mutations and job submission share one SQLite transaction.
use super::{required, select_root};
use crate::{
    Record, Workspace, lean,
    model::{self, Graph, require_revision},
    now,
    protocol::Op,
    reading,
    store::Store,
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use uuid::Uuid;

struct Mutation<'a> {
    op: Op,
    q: &'a Value,
    agent: &'a str,
    env: &'a str,
    epoch: &'a str,
}

enum Response {
    Queued(String),
    Saved(Value),
}

fn start(db: &Store, root: &str, agent: &str, title: &str) -> Result<()> {
    let graph = Graph::new(vec![]);
    let initial = graph.change(db, Op::Start, root, agent, &json!({"title":title}))?;
    db.append(&initial, "start")
}

impl Workspace {
    pub(super) fn open_objective(&self, q: &Value) -> Result<String> {
        let title = required(q, "objective")?.trim();
        // Catalog lookup and the first write share the project's single writer
        // lock. Two agents arriving together must agree on one investigation.
        let state = self.shared.lock();
        ensure!(!state.stopping, "Workspace closing");
        let db = &state.db;
        let mut matches = db
            .catalog()?
            .into_iter()
            .filter(|r| r.title.trim() == title);
        if let Some(existing) = matches.next() {
            ensure!(
                matches.next().is_none(),
                "Multiple investigations share this objective. Use list and send context with the selected root."
            );
            return Ok(existing.root);
        }
        let root = Uuid::new_v4().to_string();
        start(db, &root, q["agent"].as_str().unwrap_or("main"), title)?;
        self.shared.ready.notify_all();
        Ok(root)
    }

    pub(super) fn mutate(&self, op: Op, q: &Value) -> Result<Value> {
        let shared = &self.shared;
        let checking = matches!(op, Op::Check | Op::Discharge) || q["check"] == true;
        let env = if checking {
            lean::fingerprint(&shared.project)?
        } else if matches!(op, Op::Edit | Op::Restore) {
            lean::fingerprint(&shared.project).unwrap_or_default()
        } else {
            String::new()
        };
        let agent = q["agent"].as_str().unwrap_or("main");
        let change = Mutation {
            op,
            q,
            agent,
            env: &env,
            epoch: &shared.epoch,
        };
        let state = shared.lock();
        ensure!(!state.stopping, "Workspace closing");
        let db = &state.db;
        let roots = db.root_ids()?;
        let inline = matches!(op, Op::Run | Op::Check) && q.get("id").is_none();
        let initialize = (op == Op::Write || inline) && roots.is_empty() && q.get("root").is_none();
        let root = if op == Op::Start || initialize {
            Uuid::new_v4().to_string()
        } else {
            select_root(&roots, q)?
        };
        // New records cannot have dependents. Validate their links and inputs
        // without loading unrelated notes or large attachments. Edits and
        // reruns still propagate invalidation to existing consumers.
        let records = match op {
            Op::Edit | Op::Restore | Op::Run if !inline => db.heads(&root)?,
            Op::Check | Op::Discharge if !inline => {
                let mut ids = vec![required(q, "id")?];
                ids.extend(
                    q["with"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str),
                );
                db.inputs(&root, &ids)?
            }
            _ => {
                let ids: Vec<_> = q["links"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|link| link["id"].as_str())
                    .collect();
                db.inputs(&root, &ids)?
            }
        };
        let graph = Graph::new(records);
        let tx = db.transaction()?;
        if initialize {
            let title = q["title"]
                .as_str()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or("Research");
            start(db, &root, agent, title)?;
        }
        let (subject, changed) = change.subject(db, &graph, &root, inline)?;
        if changed {
            db.append(&subject, if inline { "write" } else { required(q, "op")? })?;
        }
        let updated = changed && subject.revision > 1;
        let material = updated && subject.version == subject.revision;
        let (graph, invalidated) = if updated {
            graph.replacing(&subject)?
        } else {
            (graph, vec![])
        };
        // Planning failures roll back both the draft and its implicit root.
        let response = if op == Op::Run || checking {
            let spec = change.plan(db, &graph, &subject)?;
            Response::Queued(self.enqueue(db, &subject, &env, agent, &spec)?)
        } else if subject.revision == 1 || material {
            Response::Saved(subject.unchecked()?)
        } else {
            Response::Saved(graph.row(db, &shared.epoch, &env, &subject.id)?)
        };
        let obsolete = if material {
            state.withdraw(&root, &graph)?
        } else {
            vec![]
        };
        tx.commit()?;
        for flag in obsolete {
            flag.store(true, Ordering::Release);
        }
        drop(state);
        shared.ready.notify_all();

        let mut row = match response {
            Response::Saved(row) => row,
            Response::Queued(job) if q["wait"] == false => {
                return Ok(json!({
                    "id":subject.id, "root":root, "revision":subject.revision, "version":subject.version,
                    "status":"pending", "job":{"id":job}, "next":{"op":"job","job":job,"wait":true},
                    "invalidated":invalidated
                }));
            }
            Response::Queued(job) => self.completed(&subject, &job, q["waitMs"].as_u64())?,
        };
        if !invalidated.is_empty() {
            row["invalidated"] = json!(invalidated);
        }
        reply(row, q["detail"] == true)
    }

    fn completed(&self, subject: &Record, job: &str, timeout: Option<u64>) -> Result<Value> {
        let outcome = self.wait(job, timeout, false)?;
        let shared = &self.shared;
        let env = if subject.is_lean() {
            lean::fingerprint(&shared.project)?
        } else {
            String::new()
        };
        let state = shared.lock();
        let graph = Graph::new(state.db.focused(&subject.root, &subject.id)?);
        let row = graph.row(&state.db, &shared.epoch, &env, &subject.id)?;
        if row["job"]["id"] != job || row["version"] != subject.version || row["stale"] == true {
            return Ok(json!({
                "status":"superseded", "id":subject.id, "root":subject.root,
                "job":job, "outcome":outcome["status"]
            }));
        }
        Ok(row)
    }
}

fn reply(mut row: Value, detail: bool) -> Result<Value> {
    model::present_kind(&mut row);
    if !detail && let Some(check) = row["check"].as_object_mut() {
        check.remove("source");
        check.remove("localSource");
    }
    reading::read(row, &json!({"detail":detail}))
}

impl Mutation<'_> {
    fn subject(
        &self,
        db: &Store,
        graph: &Graph,
        root: &str,
        inline: bool,
    ) -> Result<(Record, bool)> {
        let q = self.q;
        let agent = self.agent;
        let op = self.op;
        if matches!(
            op,
            Op::Start | Op::Create | Op::Write | Op::Edit | Op::Restore
        ) || inline
        {
            return Ok((graph.change(db, op, root, agent, q)?, true));
        }
        let record = graph.current(required(q, "id")?)?;
        require_revision(q, record)?;
        if op == Op::Discharge {
            let spec = graph.discharge(record, q, db, self.epoch, self.env)?;
            return Ok((graph.change(db, Op::Create, root, agent, &spec)?, true));
        }
        if op != Op::Run {
            return Ok((record.clone(), false));
        }
        let mut subject = record.clone();
        let mut changed = false;
        ensure!(subject.kind == "experiment", "Only a program can run");
        let prior = db.latest(&subject)?;
        ensure!(
            !prior
                .as_ref()
                .is_some_and(|j| crate::store::job_active(&j["status"])),
            "Already executing this revision"
        );
        if prior.is_some() || subject.legacy_result.is_some() {
            // Even identical source can produce a different result on a rerun.
            subject.revision = record.next_revision()?;
            subject.version = subject.revision;
            subject.legacy_result = None;
            subject.agent = agent.into();
            subject.updated = now();
            changed = true;
        }

        Ok((subject, changed))
    }

    fn plan(&self, db: &Store, graph: &Graph, subject: &Record) -> Result<Value> {
        let q = self.q;
        if self.op == Op::Run {
            return graph.program(db, subject, q);
        }
        let certify = q["certify"] == true;
        ensure!(
            !certify || subject.kind == "proof",
            "Only proofs can be certified"
        );
        ensure!(
            q["pin"] != true || subject.kind == "problem",
            "Only a successful check of the original objective can pin it"
        );
        let mode = if certify {
            "certify"
        } else {
            q["mode"].as_str().unwrap_or("development")
        };

        let mut spec = graph.plan(db, subject, q, mode)?;
        if q["pin"] == true {
            spec["pin"] = json!(true);
        }
        Ok(spec)
    }
}
