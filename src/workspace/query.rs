//! Use a consistent WAL snapshot for potentially large views. Filesystem
//! search, response rendering and long waits happen outside the writer lock.
use super::select_root;
use crate::{
    Kind, Workspace, lean,
    model::{self, Graph},
    protocol::{Op, Query},
    reading,
    store::Store,
    views,
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

impl Workspace {
    pub(super) fn query(&self, mut q: Query, cancelled: &dyn Fn() -> bool) -> Result<Value> {
        let op = q.op;
        let shared = &self.shared;
        let state = shared.lock();
        ensure!(!state.stopping, "Workspace closing");
        let db = &state.db;
        let roots = db.root_ids()?;
        if op == Op::List
            || (op == Op::Context
                && !q.review
                && q.revision.is_none()
                && q.root.is_none()
                && roots.len() != 1)
        {
            let catalog = db.catalog()?;
            drop(state);
            return reading::list(&catalog, &q);
        }
        let root = if op == Op::Library
            || (op == Op::Search
                && q.root.is_none()
                && (roots.is_empty() || q.kind.as_deref() == Some("file") && roots.len() > 1))
        {
            String::new()
        } else {
            select_root(&roots, q.root.as_deref())?
        };
        match op {
            Op::Read => {
                drop(state);
                return self.read(&root, &q);
            }
            Op::Events => {
                drop(state);
                return self.events(&root, &q, cancelled);
            }
            Op::History => return db.history(&root, &q),
            Op::Jobs => return db.jobs(&root, &q),
            Op::Export => {
                drop(state);
                let env = lean::fingerprint(&shared.project)?;
                return shared.lock().db.export(&root, &q, &shared.epoch, &env);
            }
            _ => {}
        }
        let persistent = db.persistent();
        drop(state);
        q.root = Some(root.clone());
        let mut search = matches!(op, Op::Search | Op::Library)
            .then(|| views::Search::new(&q))
            .transpose()?;
        if q.kind.as_deref() == Some("file")
            && let Some(files) = search.take()
        {
            return Ok(files.finish(&shared.project));
        }
        let mut collect = |db: &Store| -> Result<_> {
            // Resolve only for visible, current-session Lean evidence. All roots
            // in one library query share a single environment observation.
            let env = std::cell::LazyCell::new(|| shared.observations.observe(&shared.project));
            let resolve = || env.as_str();
            let session = Some(crate::model::Live {
                epoch: &shared.epoch,
                environment: &resolve,
            });
            if let Some(search) = &mut search {
                if op == Op::Library {
                    // Reverse the roots as well as their heads to keep the
                    // existing tie order without concatenating all records.
                    for id in db.root_ids()?.into_iter().rev() {
                        ensure!(!cancelled(), "Call cancelled");
                        db.search(&id, search, session)?;
                    }
                } else {
                    db.search(&root, search, session)?;
                }
                return Ok((vec![], vec![]));
            }
            let events = match op {
                Op::Context if q.since.is_none() && !q.detail => db.events(&root, None, 1)?,
                // One lookahead tells context when a summary would skip changes.
                Op::Context => db.events(&root, None, (views::CONTEXT_EVENTS + 1) as i64)?,
                Op::Snapshot => db.events(&root, None, 40)?,
                _ => vec![],
            };
            Ok((db.view_rows(&root, &q, session)?, events))
        };
        let (rows, events) = if persistent {
            let reader = Store::observer(&shared.project)?;
            let tx = reader.transaction()?;
            let view = collect(&reader)?;
            tx.commit()?;
            view
        } else {
            collect(&shared.lock().db)?
        };
        match search {
            Some(search) => Ok(search.finish(&shared.project)),
            None => views::query(&q, &rows, &events),
        }
    }

    fn events(&self, root: &str, q: &Query, cancelled: &dyn Fn() -> bool) -> Result<Value> {
        let start = Instant::now();
        let timeout = Duration::from_millis(q.wait_ms.unwrap_or_default().min(60000));
        let since = q.since.unwrap_or_default();
        let mut s = self.shared.lock();
        loop {
            ensure!(!cancelled(), "Call cancelled");
            let mut events = s.db.events(
                root,
                Some(since),
                q.limit.unwrap_or(50).clamp(1, 250) as i64,
            )?;
            if !events.is_empty() || s.stopping || start.elapsed() >= timeout {
                drop(s);
                let cursor = events
                    .last()
                    .and_then(|v| v["seq"].as_i64())
                    .unwrap_or(since);
                for event in &mut events {
                    event["readRequest"] = reading::read_request(&event["root"], event);
                }
                let mut next = q.request();
                next["root"] = json!(root);
                next["since"] = json!(cursor);
                return Ok(json!({"root":root,"events":events,"cursor":cursor,"nextRequest":next}));
            }
            s = self
                .shared
                .ready
                .wait_timeout(
                    s,
                    timeout
                        .saturating_sub(start.elapsed())
                        .min(Duration::from_millis(250)),
                )
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
    pub(super) fn read(&self, root: &str, q: &Query) -> Result<Value> {
        let id = q.id()?;
        let mut env = None;
        // Recheck the head after fingerprinting outside the service lock.
        let (row, activity) = loop {
            let state = self.shared.lock();
            let db = &state.db;
            if env.is_none()
                && !q.review
                && db.has_checks(&self.shared.epoch, Some(root))?
                && let Some(head) = db.head_revision(root, id).ok()
                && q.revision.is_none_or(|rev| rev == head)
                && db.record(root, id, head)?.is_lean()
            {
                drop(state);
                env = Some(self.shared.observations.observe(&self.shared.project));
                continue;
            }
            let session = Some((
                self.shared.epoch.as_str(),
                env.as_deref().unwrap_or_default(),
            ));
            let row = db.read_selected(root, id, q, session)?;
            break (row, db.activity(root, q));
        };
        reading::record_reply(row, q, &activity)
    }
}

impl Store {
    // Take the cursor under the same lock as the record. Otherwise the feed
    // could start after a concurrent edit that the reader has never seen.
    pub(super) fn activity(&self, root: &str, q: &Query) -> Vec<Value> {
        if q.detail
            || q.field.is_some()
            || q.offset.is_some()
            || q.limit.is_some()
            || (q.op == Op::Read && q.revision.is_some())
        {
            return vec![];
        }
        // Optional navigation must never turn a committed write into an error.
        self.events(root, None, 16).unwrap_or_default()
    }

    pub(crate) fn read_selected(
        &self,
        root: &str,
        id: &str,
        q: &Query,
        session: Option<(&str, &str)>,
    ) -> Result<Value> {
        let mut row = if let Some(rev) = q.revision
            && rev
                != self
                    .head_revision(root, id)
                    .map_err(|_| reading::missing(root, id))?
        {
            self.historical(root, id, rev, q)?
        } else {
            let graph = Graph::new(self.focused(root, id)?);
            let record = graph.get(id).map_err(|_| reading::missing(root, id))?;
            let mut current = graph.focus_row(self, session, id)?;
            if let Some(job) = q.job.as_deref()
                && current["job"]["id"] != job
            {
                current = self.historical(&record.root, id, record.revision, q)?;
            } else if q.detail && !q.review && record.kind == Kind::Proof {
                if current["stale"] == true {
                    // A statement may have changed after the proof search
                    // without changing this proof's own revision.
                    if q.revision.is_some() {
                        current["proposition"] = self.pinned_proposition(record)?.into();
                    }
                } else {
                    current["proposition"] = graph.proposition(record)?.into();
                }
            }
            current
        };
        model::present_kind(&mut row);
        Ok(row)
    }

    fn jobs(&self, root: &str, q: &Query) -> Result<Value> {
        let jobs = self.jobs_for(
            root,
            q.id.as_deref(),
            q.limit.unwrap_or(30).min(250) as i64,
            q.offset.unwrap_or_default() as i64,
        )?;
        Ok(json!({"root":root,"jobs":jobs}))
    }

    fn history(&self, root: &str, q: &Query) -> Result<Value> {
        let id = q.id()?;
        let total = self.head_revision(root, id)?;
        let end = total - (q.offset.unwrap_or_default() as i64).min(total);
        let limit = q.limit.unwrap_or(20).min(100);
        let mut history = vec![];
        for rev in (1..=end).rev().take(limit) {
            let h = self.record(root, id, rev)?;
            history.push(json!({
                "revision":rev, "version":h.version, "agent":h.agent,
                "title":h.title, "updated":h.updated
            }));
        }
        Ok(json!({"root":root,"id":id,"total":total,"history":history}))
    }

    // A continuation may arrive after a concurrent edit. Recover the matching
    // output or source, without projecting a past proof verdict onto the head.
    fn historical(&self, root: &str, id: &str, rev: i64, q: &Query) -> Result<Value> {
        let record = self.record(root, id, rev)?;
        let mut row = record.wire()?;
        row["status"] = json!("historical");
        if record.kind == Kind::Proof {
            row["name"] = record.lean_name().into();
            if q.detail && !q.review {
                row["proposition"] = self.pinned_proposition(&record)?.into();
            }
        }
        let mut job = match q.job.as_deref() {
            Some(id) => self.job(id, false)?,
            None => match self.latest_result(&record)? {
                Some(job) => job,
                None => return Ok(row),
            },
        };
        ensure!(
            job["root"] == root
                && job["subject"] == id
                && job["version"] == record.version
                && job["scratch"] != true,
            "Job does not belong to this record version"
        );
        if let Some(mut result) = job.as_object_mut().and_then(|m| m.remove("result")) {
            row["job"] = job;
            if record.kind == Kind::Program {
                row["result"] = result;
            } else if result["source"].is_string() {
                row["check"] = json!({"status":"historical","source":result["source"].take()});
            }
        }
        Ok(row)
    }
}

#[cfg(test)]
#[test]
fn first_formalization_is_free_but_replacing_or_clearing_it_needs_acceptance() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ws = Workspace::open(dir.path(), false)?;
    let opened = ws.handle(json!({"op":"open","objective":"A question in prose"}))?;
    let root = opened["root"].as_str().unwrap();
    ws.handle(json!({"op":"write","id":root,"revision":1,"title":"Clarified question"}))?;
    ws.handle(json!({"op":"write","id":root,"revision":2,"formal":"1 = 2"}))?;
    ws.handle(json!({"op":"write","id":root,"revision":3,"title":"Short caption"}))?;
    assert_eq!(
        ws.shared.lock().db.require_accepted_objective(root, 3)?,
        ("firstFormalization", 3)
    );
    ws.handle(json!({"op":"write","id":root,"revision":4,"formal":""}))?;
    let revised = ws.handle(json!({"op":"write","id":root,"revision":5,"formal":"1 = 1"}))?;
    let proof = ws.handle(json!({"op":"write","proves":{"id":root,"revision":6},"lean":"rfl"}))?;
    for reply in [
        revised,
        proof,
        ws.handle(json!({}))?,
        ws.handle(json!({"op":"read","id":"@1"}))?,
    ] {
        assert!(reply["finishRequest"].is_null(), "{reply}");
        assert!(reply["completion"].as_str().unwrap().contains("pin:true"));
    }
    for op in ["check", "finalize"] {
        let err = ws
            .handle(json!({"op":op,"id":"@1","revision":1}))
            .unwrap_err();
        assert!(err.to_string().contains("pin:true"), "{err:#}");
    }
    assert!(
        ws.handle(json!({"op":"jobs"}))?["jobs"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    Ok(())
}

#[cfg(test)]
#[test]
fn publication_follows_the_requested_certificate_through_an_overlapping_check() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ws = Workspace::open(dir.path(), true)?;
    let opened = ws.handle(json!({"op":"open","objective":"Identity","formal":"True"}))?;
    let root = opened["root"].as_str().unwrap();
    ws.handle(json!({"op":"write","proves":root,"lean":"trivial"}))?;
    let guard = ws.shared.lock();
    let db = &guard.db;
    let proof = db.record(root, "@1", 1)?;
    let enqueue = |mode| {
        ws.enqueue(
            db,
            &proof,
            "env",
            "agent",
            &json!({"mode":mode,"target":"True","draft":"trivial"}),
        )
    };
    let id = enqueue("certify")?;
    let mut job = db.job_summary(&id)?;
    let hash = "a".repeat(64);
    let source = "theorem identity_test : True := by trivial";
    let result = json!({"status":"checked","source":source,"objectiveHash":hash,"verification":{
        "kernelReplay":true,"freshReplay":true,"environment":"env","objectiveHash":hash,
        "theorem":proof.lean_name(),"targetHash":"target","sourceHash":crate::digest(source)}});
    db.claim_for_test(&mut job)?;
    db.finish_job(&mut job, &result)?;
    let q = Query {
        op: Op::Export,
        id: Some("@1".into()),
        revision: Some(1),
        job: Some(id),
        ..Query::default()
    };
    let export = || db.export(root, &q, &ws.shared.epoch, "env");
    let ordinary = enqueue("check")?;
    let published = export()?;
    assert_eq!(published["source"], source);
    assert_eq!(published["verification"]["objectiveStatus"], "original");
    assert_eq!(published["acceptedObjective"]["revision"], 1);
    assert_eq!(published["acceptedObjective"]["formal"], "True");
    db.finish_job(
        &mut db.job_summary(&ordinary)?,
        &json!({"status":"cancelled"}),
    )?;
    let replacement = enqueue("certify")?;
    let mut replacement = db.job_summary(&replacement)?;
    db.claim_for_test(&mut replacement)?;
    db.finish_job(&mut replacement, &result)?;
    assert!(export().unwrap_err().to_string().contains("superseded"));
    Ok(())
}
