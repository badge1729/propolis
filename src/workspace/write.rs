//! Record mutations and job submission share one SQLite transaction.
use super::select_root;
use crate::{
    Kind, Record, Workspace, lean,
    model::{self, Draft, Graph, require_revision},
    now,
    protocol::{Execution, Mutation, Op, Query, Subject},
    reading,
    store::Store,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use uuid::Uuid;

impl Workspace {
    pub(super) fn open_objective(
        &self,
        agent: &str,
        draft: &Draft,
        distinct: bool,
    ) -> Result<String> {
        let title = draft.title.as_deref().context("Provide objective")?;
        // Catalog lookup and the first write share the project's single writer
        // lock. Two agents arriving together must agree on one investigation.
        let state = self.shared.lock();
        ensure!(!state.stopping, "Workspace closing");
        let db = &state.db;
        if let Some(existing) = db.by_title(title, distinct)? {
            ensure!(
                draft.formal.as_ref().is_none_or(|v| v == &existing.formal)
                    && draft
                        .content
                        .as_ref()
                        .is_none_or(|v| v == &existing.content)
                    && draft
                        .modules
                        .as_ref()
                        .is_none_or(|v| v == &existing.modules),
                "This investigation already exists with different starting details. Open by title and inspect the target before editing."
            );
            return Ok(existing.root);
        }
        let root = Uuid::new_v4().to_string();
        let seed = Record {
            id: root.clone(),
            root: root.clone(),
            kind: Kind::Problem,
            ..Default::default()
        };
        let r = Graph::new(vec![]).change(db, agent, None, seed, draft)?;
        db.append(&r, "open")?;
        self.shared.ready.notify_all();
        Ok(root)
    }

    pub(super) fn mutate(&self, change: Mutation, cancelled: &dyn Fn() -> bool) -> Result<Value> {
        let shared = &self.shared;
        let env = if change.execution.uses_lean() {
            lean::fingerprint(&shared.project)?
        } else {
            String::new()
        };

        let state = shared.lock();
        ensure!(!state.stopping, "Workspace closing");
        let db = &state.db;
        let roots = db.root_ids()?;
        ensure!(
            !roots.is_empty(),
            "Use open with an objective before writing"
        );
        let root = select_root(&roots, change.root.as_deref())?;
        let tx = db.transaction()?;
        let manuscript = match &change.subject {
            Subject::FinalProof {
                paper: Some(request),
                ..
            } => Some(request.load(db, &root, &shared.project)?),
            _ => None,
        };
        let (graph, subject, action) = change.prepare(db, &root)?;
        if let Some(action) = action
            && !change.scratch
        {
            db.append(&subject, action)?;
        }
        let edited = action.is_some() && subject.revision > 1;
        let material = edited && subject.version == subject.revision;
        let (graph, invalidated) = if edited {
            graph.replacing(&subject)?
        } else {
            (graph, vec![])
        };
        // Retire obsolete work before submitting its replacement. Only signal
        // running processes after a successful commit.
        let flags = if material {
            state.withdraw(&root, &subject.id, &invalidated)?
        } else {
            vec![]
        };
        let job = change
            .plan(db, &graph, &subject)?
            .map(|spec| self.enqueue(db, &subject, &env, &change.agent, &spec))
            .transpose()?;
        let metadata = edited && !material;
        let mut draft = Value::Null;
        if job.is_none() && !metadata {
            draft = subject.unchecked()?;
            subject.offer_finish(db, &mut draft)?;
            if subject.kind == Kind::Argument && subject.target().is_some_and(|l| l.id == root) {
                draft["completion"] = json!(crate::protocol::COMPLETION);
            }
        }
        tx.commit()?;
        for flag in flags {
            flag.store(true, Ordering::Release);
        }
        let q = Query {
            op: Op::Write,
            agent: Some(change.agent),
            detail: change.detail,
            ..Query::default()
        };
        let activity = if job.is_none() && !metadata {
            db.activity(&root, &q)
        } else {
            vec![]
        };
        drop(state);
        shared.ready.notify_all();
        let (mut row, activity) = match job {
            None if metadata => {
                // Reuse the exact read path, including the environment guard.
                return self.read(
                    &root,
                    &Query {
                        id: Some(subject.id),
                        revision: Some(subject.revision),
                        ..q
                    },
                );
            }
            None => (draft, activity),
            Some(job) if matches!(change.subject, Subject::FinalProof { .. }) => {
                return self.finalize(&subject, &job, manuscript, cancelled);
            }
            Some(job) if change.scratch => {
                let timeout = if change.wait { change.wait_ms } else { Some(0) };
                let job = self.wait(Some(&root), &job, timeout, false, cancelled)?;
                return super::jobs::render_job(job, &q);
            }
            Some(job) if !change.wait => (
                json!({
                    "id":subject.id,"kind":subject.kind,"root":root,"revision":subject.revision,"version":subject.version,
                    "status":"pending","job":{"id":job,"status":"pending"},"next":reading::next_job(&root, &job, &q)
                }),
                vec![],
            ),
            Some(job) => self.completed(&subject, &job, change.wait_ms, &q, cancelled)?,
        };
        if !invalidated.is_empty() {
            row["invalidated"] = json!(invalidated);
        }
        model::present_kind(&mut row);
        if !q.detail
            && let Some(check) = row["check"].as_object_mut()
        {
            check.remove("source");
            check.remove("challenge");
            check.remove("localSource");
        }
        reading::record_reply(row, &q, &activity)
    }

    fn completed(
        &self,
        subject: &Record,
        job: &str,
        timeout: Option<u64>,
        q: &Query,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(Value, Vec<Value>)> {
        let outcome = self.wait(Some(&subject.root), job, timeout, false, cancelled)?;
        let shared = &self.shared;
        let env = if subject.is_lean() {
            lean::fingerprint(&shared.project)?
        } else {
            String::new()
        };
        let state = shared.lock();
        let graph = Graph::new(state.db.focused(&subject.root, &subject.id)?);
        let pending = crate::store::job_active(&outcome["status"]);
        let current = graph
            .current(&subject.id)
            .is_ok_and(|r| r.version == subject.version);
        if !current || (subject.is_lean() && outcome["environment"] != env) {
            return Ok((
                json!({
                    "status":"superseded", "id":subject.id, "root":subject.root,
                    "revision":subject.revision, "version":subject.version,
                    "job":{"id":job,"status":outcome["status"]}, "outcome":outcome["status"]
                }),
                vec![],
            ));
        }
        let mut row = graph.subject_row(
            &state.db,
            Some((&shared.epoch, &env)),
            subject,
            Some(outcome),
        )?;
        if pending {
            row["next"] = reading::next_job(&subject.root, job, q);
            return Ok((row, vec![]));
        }
        Ok((row, state.db.activity(&subject.root, q)))
    }
}

impl Mutation {
    /// Pick just the affected records and their dependencies, including
    /// references introduced by a restore or a new pin.
    fn prepare(&self, db: &Store, root: &str) -> Result<(Graph, Record, Option<&'static str>)> {
        let mut pins: Vec<_> = self
            .draft
            .links
            .iter()
            .flatten()
            .chain(&self.draft.add_links)
            .map(|p| p.id.as_str())
            .collect();
        let mut restore = None;
        let (at, records) = match &self.subject {
            Subject::New => {
                let graph = Graph::new(db.inputs(root, &pins)?);
                let id = if self.scratch {
                    format!("scratch-{}", Uuid::new_v4())
                } else {
                    db.next_id(root)?
                };
                let new = Record {
                    id,
                    root: root.into(),
                    ..Default::default()
                };
                let r = graph.change(db, &self.agent, None, new, &self.draft)?;
                return Ok((graph, r, Some("write")));
            }
            Subject::FinalProof { id, revision, .. } => {
                ensure!(
                    db.persistent(),
                    "Finalization requires a persistent project"
                );
                let mut graph = Graph::new(db.inputs(root, &[id])?);
                let proof = graph.get(id)?;
                if let Some(revision) = revision {
                    require_revision(*revision, proof)?;
                }
                let target = proof.objective_target().context(
                    "Finalize a saved, unconditional Lean proof or refutation of the original root. Use check and export for other results."
                )?;
                db.require_opening(root, target.version)?;
                let saved = graph.prepare_proof(db, id, None)?;
                return Ok((graph, saved, None));
            }
            Subject::Restore(at, rev) => {
                let base = db.record(root, &at.id, *rev)?;
                pins.extend(base.links.iter().map(|l| l.id.as_str()));
                let records = db.for_change(root, &at.id, &pins)?;
                restore = Some(base);
                (at, records)
            }
            Subject::Edit(at) if self.draft.metadata_only() => {
                let records = db.for_metadata(root, &at.id)?;
                let title_is_claim = self.draft.title.is_some()
                    && records.iter().any(|r| r.id == at.id && r.title_is_claim());
                (
                    at,
                    if title_is_claim {
                        db.for_change(root, &at.id, &pins)?
                    } else {
                        records
                    },
                )
            }
            Subject::Retest(at, _) => (at, db.for_metadata(root, &at.id)?),
            Subject::Saved(at) if self.execution.uses_lean() => (at, db.inputs(root, &[&at.id])?),
            Subject::Edit(at) | Subject::Saved(at) => (at, db.for_change(root, &at.id, &pins)?),
        };
        let mut graph = Graph::new(records);
        require_revision(at.revision, graph.get(&at.id)?)?;
        let (r, action) = match &self.subject {
            Subject::Edit(_) | Subject::Restore(..) => {
                let action = if restore.is_some() {
                    "restore"
                } else {
                    "write"
                };
                let base = match restore {
                    Some(r) => r,
                    None => graph.prepare_proof(db, &at.id, Some(&self.draft))?,
                };
                (
                    graph.change(db, &self.agent, Some(graph.get(&at.id)?), base, &self.draft)?,
                    Some(action),
                )
            }
            Subject::Retest(_, against) => (
                graph.replay(db, &self.agent, graph.get(&at.id)?, *against)?,
                Some("run"),
            ),
            Subject::Saved(_)
                if graph.get(&at.id)?.kind == Kind::Proof && self.execution.uses_lean() =>
            {
                (graph.prepare_proof(db, &at.id, None)?, None)
            }
            Subject::Saved(_) => {
                let record = graph.current(&at.id)?;
                if matches!(self.execution, Execution::Run { .. }) {
                    self.rerun(db, record)?
                } else {
                    (record.clone(), None)
                }
            }
            Subject::New | Subject::FinalProof { .. } => unreachable!(),
        };
        Ok((graph, r, action))
    }

    fn rerun(&self, db: &Store, record: &Record) -> Result<(Record, Option<&'static str>)> {
        let mut subject = record.clone();
        let mut action = None;
        ensure!(subject.kind == Kind::Program, "Only a program can run");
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
            subject.agent.clone_from(&self.agent);
            subject.updated = now();
            action = Some("run");
        }

        Ok((subject, action))
    }

    fn plan(&self, db: &Store, graph: &Graph, subject: &Record) -> Result<Option<Value>> {
        let mut spec = match &self.execution {
            Execution::Save => return Ok(None),
            Execution::Run { output_limit } => {
                graph.program(db, subject, self.timeout_ms, *output_limit)?
            }
            Execution::Pin => {
                ensure!(
                    subject.kind == Kind::Problem,
                    "Only a successful check of the original objective can pin it"
                );
                let mut spec = graph.plan(db, subject, self.timeout_ms, lean::Mode::Check)?;
                spec["pin"] = json!(true);
                spec
            }
            Execution::Check { mode, compare_to } => {
                ensure!(
                    *mode != lean::Mode::Certify || subject.kind == Kind::Proof,
                    "Only proofs can be certified"
                );
                let mut spec = graph.plan(db, subject, self.timeout_ms, *mode)?;
                if matches!(&self.subject,Subject::FinalProof{paper:Some(p),..} if p.palomar()) {
                    spec["palomar"] = json!(true);
                }
                if let Some(prior) = compare_to {
                    spec["compareTo"] = json!(prior);
                }
                spec
            }
        };
        if self.scratch {
            spec["scratch"] = json!(true);
        }
        Ok(Some(spec))
    }
}
