//! Use a consistent WAL snapshot for potentially large views. Filesystem
//! search, response rendering and long waits happen outside the writer lock.
use crate::{
    Kind, Workspace,
    model::{self, Graph},
    protocol::{ContextMode, Op, Query, SearchSources},
    reading,
    store::{Roots, Store},
    views,
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

enum View {
    Ready(Value),
    Rows {
        rows: Vec<model::ViewRecord>,
        events: Vec<crate::store::Event>,
        scope: Option<views::Scope>,
        guard: Option<String>,
    },
}

impl Workspace {
    // Keep related reads on a single committed image. A persistent project
    // can release its writer while the reader loads records and observes Lean.
    fn snapshot<T>(
        &self,
        q: &Query,
        cancelled: &dyn Fn() -> bool,
        read: impl FnOnce(&Store, model::Live<'_>) -> Result<T>,
        render: impl FnOnce(T, &Query) -> Result<Value>,
    ) -> Result<Value> {
        let shared = &self.shared;
        let env = std::cell::OnceCell::new();
        let live = model::Live {
            epoch: &shared.epoch,
            environment: &|| {
                env.get_or_init(|| {
                    shared
                        .fingerprint(cancelled)
                        .map_err(|error| format!("Cannot confirm Lean results. {error:#}"))
                })
                .as_deref()
                .map_err(String::as_str)
            },
        };
        let state = shared.lock();
        let value = if state.db.persistent() {
            drop(state);
            read(&Store::observer(&shared.project)?, live)?
        } else {
            let value = read(&state.db, live)?;
            drop(state);
            value
        };
        ensure!(!cancelled(), "Call cancelled");
        let warning = env.into_inner().and_then(Result::err);
        reading::render(q, warning, |query| render(value, query))
    }

    pub(super) fn query(&self, mut q: Query, cancelled: &dyn Fn() -> bool) -> Result<Value> {
        let op = q.op;
        let shared = &self.shared;
        let state = shared.lock();
        ensure!(!state.stopping, "Workspace closing");
        let db = &state.db;
        q.root = match op {
            Op::List => None,
            _ => match db.select_root(q.root.as_deref())? {
                Roots::One(id) => Some(id),
                _ if op == Op::Context
                    && q.id.is_none()
                    && q.area.is_none()
                    && q.kind.is_none()
                    && q.since.is_none() =>
                {
                    None
                }
                roots => Some(roots.required()?),
            },
        };
        let Some(root) = q.root.as_deref() else {
            let catalog = db.catalog()?;
            drop(state);
            return reading::list(&catalog, &q);
        };
        match op {
            Op::Read => {
                drop(state);
                return self.read(root, &q, cancelled);
            }
            Op::Events => {
                drop(state);
                return self.events(root, &q, cancelled);
            }
            Op::Export => {
                drop(state);
                let env = shared.fingerprint(cancelled)?;
                return self.snapshot(
                    &q,
                    cancelled,
                    |db, live| db.export(root, &q, live.epoch, &env),
                    |reply, _| Ok(reply),
                );
            }
            _ => {}
        }
        drop(state);
        self.snapshot(
            &q,
            cancelled,
            |db, live| {
                let events = match op {
                    Op::History => return db.history(root, &q).map(View::Ready),
                    Op::Jobs => return db.jobs(root, &q).map(View::Ready),
                    Op::Context if q.since.is_none() && !q.detail => db.events(root, None, 1)?,
                    // One lookahead tells context when a summary would skip changes.
                    Op::Context => db.events(root, None, (views::CONTEXT_EVENTS + 1) as i64)?,
                    Op::Snapshot => db.events(root, None, 40)?,
                    _ => vec![],
                };
                let mut guard = None;
                if op == Op::Snapshot
                    && q.compact
                    && let Some(last) = events.last()
                {
                    // The visible warning is part of the view, just like a
                    // valid fingerprint. An unchanged failure needs no redraw.
                    let environment = db.has_checks(live.epoch, root)?.then(live.environment);
                    let token = |seq: Option<i64>| {
                        crate::digest(json!([live.epoch, root, environment, seq]).to_string())
                    };
                    let next = token(last.seq);
                    if let Some(old) = &q.page_guard {
                        if *old == next {
                            return Ok(View::Ready(json!({"root":root,"unchanged":true})));
                        }
                        if let Some(prev) = events.iter().rev().nth(1)
                            && q.since == prev.seq
                            && *old == token(prev.seq)
                            && last.kind == "document"
                            && let Some(card) = db.isolated_document(root, &last.id, &q)?
                        {
                            return Ok(View::Ready(
                                json!({"root":root,"since":q.since,"document":card,
                            "events":events,"pageGuard":next}),
                            ));
                        }
                    }
                    guard = Some(next);
                }
                let scope = (q.context_mode() == ContextMode::Focus)
                    .then(|| db.scope(root))
                    .transpose()?;
                let rows = db.view_rows(root, &q, (!q.review).then_some(live))?;
                Ok(View::Rows {
                    rows,
                    events,
                    scope,
                    guard,
                })
            },
            |view, query| match view {
                View::Ready(reply) => Ok(reply),
                View::Rows {
                    rows,
                    events,
                    scope,
                    guard,
                } => {
                    let mut reply = views::query_in_scope(query, &rows, &events, scope)?;
                    if let Some(tag) = guard {
                        reply["pageGuard"] = tag.into();
                    }
                    Ok(reply)
                }
            },
        )
    }

    pub(super) fn search(
        &self,
        mut q: Query,
        sources: SearchSources,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value> {
        let state = self.shared.lock();
        ensure!(!state.stopping, "Workspace closing");
        q.root = if q.op == Op::Library {
            None
        } else {
            match state.db.select_root(q.root.as_deref())? {
                Roots::Empty => None,
                Roots::Multiple if !sources.records => None,
                roots => Some(roots.required()?),
            }
        };
        drop(state);
        let mut search = views::Search::with_sources(&q, sources)?;
        let finish = |search: views::Search<'_>| {
            let reply = search.finish_with(&self.shared.project, cancelled);
            ensure!(!cancelled(), "Call cancelled");
            Ok(reply)
        };
        if !sources.records || (q.op != Op::Library && q.root.is_none()) {
            return finish(search);
        }
        self.snapshot(
            &q,
            cancelled,
            |db, live| {
                if let Some(root) = &q.root {
                    db.search(root, &mut search, Some(live))?;
                } else {
                    // Reverse roots as well as heads to keep library tie order.
                    for id in db.root_ids()?.into_iter().rev() {
                        ensure!(!cancelled(), "Call cancelled");
                        db.search(&id, &mut search, Some(live))?;
                    }
                }
                Ok(search)
            },
            |search, _| finish(search),
        )
    }

    fn events(&self, root: &str, q: &Query, cancelled: &dyn Fn() -> bool) -> Result<Value> {
        let start = Instant::now();
        let timeout = Duration::from_millis(q.wait_ms.unwrap_or_default().min(60000));
        let since = q.since.unwrap_or_default();
        let mut s = self.shared.lock();
        loop {
            ensure!(!cancelled(), "Call cancelled");
            let events = s.db.events(
                root,
                Some(since),
                q.limit.unwrap_or(50).clamp(1, 250) as i64,
            )?;
            if !events.is_empty() || s.stopping || start.elapsed() >= timeout {
                drop(s);
                let cursor = events.last().and_then(|v| v.seq).unwrap_or(since);
                let events = events
                    .into_iter()
                    .map(|event| {
                        let mut wire = json!(event);
                        wire["readRequest"] = q.route.request(event.read_request());
                        wire
                    })
                    .collect::<Vec<_>>();
                let mut next = q.request();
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
    pub(super) fn read(
        &self,
        root: &str,
        q: &Query,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value> {
        let id = q.id()?;
        self.snapshot(
            q,
            cancelled,
            |db, live| {
                let row = db.read_selected(root, id, q, (!q.review).then_some(live))?;
                Ok((row, db.activity(root, q)))
            },
            |(row, activity), query| reading::record_reply(row, query, &activity),
        )
    }
}

impl Store {
    // Take the cursor under the same lock as the record. Otherwise the feed
    // could start after a concurrent edit that the reader has never seen.
    pub(super) fn activity(&self, root: &str, q: &Query) -> Vec<crate::store::Event> {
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
        session: Option<model::Live<'_>>,
    ) -> Result<Value> {
        let mut row = if let Some(rev) = q.revision
            && rev != self.head_revision(root, id)?
        {
            self.historical(root, id, rev, q)?
        } else {
            let graph = Graph::new(self.focused(root, id)?);
            let record = graph
                .get(id)
                .map_err(|_| crate::Failure::missing(root, id))?;
            let view = graph.subject_row(self, session, record, None)?;
            let mut current = view.render(record)?;
            if let Some(job) = q.job.as_deref()
                && view.job.as_ref().is_none_or(|saved| saved.id != job)
            {
                current = self.historical(&record.root, id, record.revision, q)?;
            } else if q.detail && !q.review && record.kind() == Kind::Proof {
                if view.state == crate::model::State::Stale {
                    // A statement may have changed after the proof search
                    // without changing this proof's own revision.
                    if q.revision.is_some() {
                        current["proposition"] = self.pinned_proposition(record)?.into();
                    }
                } else {
                    current["proposition"] = graph.proposition(record)?.into();
                }
            }
            if id == root && q.detail && !q.review {
                current["objectiveReview"] = self.objective_review(root)?;
            }
            current
        };
        model::present_kind(&mut row);
        Ok(row)
    }

    fn jobs(&self, root: &str, q: &Query) -> Result<Value> {
        let limit = q.limit.unwrap_or(30).clamp(1, 250);
        let offset = q.offset.unwrap_or_default();
        // Anchor the continuation to an immutable submission, independent of changing job states.
        let anchor = q.page_guard.as_deref();
        if let Some(id) = anchor {
            ensure!(
                offset == 0 && self.has_job(root, id, q.id.as_deref())?,
                "Invalid job continuation. Restart with jobs"
            );
        }
        let mut jobs = self.jobs_for(
            root,
            q.id.as_deref(),
            limit as i64 + 1,
            i64::try_from(offset)?,
            anchor,
        )?;
        let mut out = json!({"root":root});
        if jobs.len() > limit {
            jobs.pop();
            let mut next = q.next_page(0);
            next["pageGuard"] = json!(jobs[limit - 1].id);
            out["pageRequest"] = next;
        }
        out["jobs"] = serde_json::to_value(jobs)?;
        Ok(out)
    }

    fn history(&self, root: &str, q: &Query) -> Result<Value> {
        let id = q.id()?;
        let total = self.head_revision(root, id)?;
        let top = q
            .page_guard
            .as_deref()
            .map(str::parse::<i64>)
            .transpose()?
            .unwrap_or(total);
        ensure!((1..=total).contains(&top), "Invalid history anchor");
        let offset = q.offset.unwrap_or_default();
        let end = top - i64::try_from(offset)?.min(top);
        let limit = q.limit.unwrap_or(20).clamp(1, 100);
        let mut history = vec![];
        for rev in (1..=end).rev().take(limit) {
            let h = self.record(root, id, rev)?;
            history.push(json!({
                "revision":rev, "version":h.version, "agent":h.agent,
                "title":h.title, "updated":h.updated
            }));
        }
        let mut out = json!({"root":root,"id":id,"total":top,"history":history});
        if end > limit as i64 {
            let mut next = q.next_page(offset + limit);
            next["pageGuard"] = json!(top.to_string());
            out["pageRequest"] = next;
        }
        Ok(out)
    }

    // A continuation may arrive after a concurrent edit. Recover the matching
    // output or source, without projecting a past proof verdict onto the head.
    fn historical(&self, root: &str, id: &str, rev: i64, q: &Query) -> Result<Value> {
        let record = self.record(root, id, rev)?;
        let mut row = record.wire(None)?;
        row["status"] = json!("historical");
        if record.kind() == Kind::Proof && q.detail && !q.review {
            row["proposition"] = self.pinned_proposition(&record)?.into();
        }
        let mut job = match q.job.as_deref() {
            Some(id) => self.job(id, false)?,
            None => match self.latest_result(&record)? {
                Some(job) => job,
                None => return Ok(row),
            },
        };
        ensure!(
            job.root == root && job.subject == id && job.version == record.version && !job.scratch,
            "Job does not belong to this record version"
        );
        if let Some(result) = job.result.take() {
            row["job"] = serde_json::to_value(job)?;
            if record.kind() == Kind::Program {
                row["result"] = result.into_wire();
            } else if let Some(source) = result.source {
                row["check"] = json!({"status":"historical","source":source});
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
            &guard,
            &proof,
            "env",
            "agent",
            &json!({"mode":mode,"target":"True","draft":proof.content,"name":proof.lean_name(),"objective":"proves"}),
        ).map(|(id, _)| id)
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
        ..Query::default()
    };
    let publish = || {
        db.with_certificate(
            root,
            &proof.id,
            proof.revision,
            model::Live {
                epoch: &ws.shared.epoch,
                environment: &|| Ok("env"),
            },
            Some(&id),
            |_, _, _, _| Ok(()),
        )
    };
    let ordinary = enqueue("check")?;
    publish()?;
    let published = db.export(root, &q, &ws.shared.epoch, "env")?;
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
    assert!(publish().unwrap_err().to_string().contains("superseded"));
    assert_eq!(
        db.export(root, &q, &ws.shared.epoch, "env")?["source"],
        source
    );
    Ok(())
}
