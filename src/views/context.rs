//! Compact evidence for resuming an investigation or independently reviewing an attempt.
use super::{Index, Kind, Row, State, Target, array, short};
use crate::{
    protocol::{ContextMode, Query},
    reading::{chars, events_request, read_pin, string_chars},
    store::Outcome,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::HashSet;

mod select;

// Account for complete fields including JSON escaping. When something cannot
// fit, leave a revision-bound read instead of showing half of a hypothesis.
struct Brief {
    data: Value,
    left: usize,
}

impl Brief {
    fn new(mut data: Value, budget: usize) -> Option<Self> {
        data["truncated"] = json!(false);
        let left = budget.checked_sub(chars(&data))?;
        Some(Self { data, left })
    }

    fn finish(mut self) -> Value {
        if self.data["truncated"] != true {
            self.data.as_object_mut().unwrap().remove("truncated");
        }
        self.data
    }

    fn within<T>(&mut self, cap: usize, write: impl FnOnce(&mut Self) -> T) -> T {
        let reserved = self.left.saturating_sub(cap);
        self.left -= reserved;
        let result = write(self);
        self.left += reserved;
        result
    }

    fn omit(&mut self) {
        self.data["truncated"] = json!(true);
    }

    fn charge(&mut self, cost: usize) -> bool {
        if cost > self.left {
            self.omit();
            return false;
        }
        self.left -= cost;
        true
    }

    fn field(&mut self, name: &str, value: &Value) -> bool {
        let fits = self.charge(name.len() + 4 + chars(value));
        if fits {
            self.data[name] = value.clone();
        }
        fits
    }

    fn overhead(&self, key: &str) -> usize {
        if self.data[key].is_array() {
            1
        } else {
            key.len() + 6
        }
    }

    fn push(&mut self, key: &str, item: Value) -> bool {
        if !self.charge(self.overhead(key) + chars(&item)) {
            return false;
        }
        if item["truncated"] == true {
            self.omit();
        }
        if !self.data[key].is_array() {
            self.data[key] = json!([]);
        }
        self.data[key].as_array_mut().unwrap().push(item);
        true
    }

    // Account for the escaped string before copying any part of a large field.
    fn text(&mut self, name: &str, text: &str) -> bool {
        if text.is_empty() {
            return true;
        }
        if text.len() > self.left.saturating_mul(4) {
            self.omit();
            return false;
        }
        let fits = self.charge(name.len() + 4 + string_chars(text));
        if fits {
            self.data[name] = text.into();
        }
        fits
    }

    fn optional(&mut self, key: &str, value: &Value) {
        if !value.is_null() && value != "" {
            self.field(key, value);
        }
    }

    fn modules(&mut self, row: Row<'_>) {
        if let Some(statement) = row.record.body.statement()
            && !statement.modules.is_empty()
        {
            self.field("modules", &json!(statement.modules));
        }
    }

    fn extend(&mut self, key: &str, items: impl Iterator<Item = Value>) {
        for item in items {
            if !self.push(key, item) {
                break;
            }
        }
    }
}

// Link identities remain exact even when another agent has edited the target.
fn reference(db: &Index<'_>, owner: Row<'_>, link: &super::Link, review: bool) -> Value {
    let mut pin = db.pin(owner, link);
    pin["readRequest"] = db.route.request(read_pin(
        db.root.id(),
        &link.id,
        Some(link.revision),
        review,
    ));
    if !review && let Target::Current(target) = db.target(owner, link) {
        pin["status"] = target.facts.state.name().into();
        if link.is_claim() {
            pin["title"] = json!(short(target.label(), 80));
        }
    }
    pin
}

fn diagnostics(item: &mut Brief, row: Row<'_>) {
    if let Some(job) = row.job() {
        item.field("job", &job);
    }
    if row.facts.state == State::Stale {
        return;
    }
    let check = row.facts.check.as_ref().unwrap_or(&Value::Null);
    if let Some(v) = check.get("verification") {
        let receipt = json!({"mode":v["mode"], "root":v["root"],
            "theorem":v["theorem"], "freshReplay":v["freshReplay"]});
        item.field("verification", &receipt);
    }
    for key in ["goals", "errors", "gaps"] {
        if let Some(first) = array(check, key).first() {
            item.push(key, first.clone());
            if array(check, key).len() > 1 {
                item.omit();
            }
        }
    }
    for key in ["error", "delta"] {
        item.optional(key, &check[key]);
    }
    if !row.facts.proofs.is_empty() {
        item.field("proofs", &json!(row.facts.proofs));
    }
}

// Reuse an exact case only if the claim changed and all other inputs
// still match. Running a saved program always requires an explicit request.
fn retest(db: &Index<'_>, row: Row<'_>) -> Option<Value> {
    if row.facts.state != State::Stale || row.record.body.witness().is_none() {
        return None;
    }
    let mut inputs = row.links().iter().filter(|p| p.rel == "input");
    let claim = inputs.next()?;
    let head = db.by_id.get(claim.id.as_str())?;
    if !head.record.is_goal()
        || head.facts.state == State::Stale
        || !matches!(db.target(row, claim), Target::Changed)
        || inputs.any(|p| db.target(row, p).stale())
    {
        return None;
    }
    Some(
        db.route
            .request(json!({"op":"run","root":db.root.id(),"id":row.id(),
        "revision":row.record.revision,"against":head.record.revision})),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Focus,
    Neighbor,
    Review,
    Input,
}

fn summary(db: &Index<'_>, row: Row<'_>, view: View, cap: usize) -> Option<Value> {
    let independent = matches!(view, View::Review | View::Input);
    let mut data = if independent {
        row.identity()
    } else {
        row.card()
    };
    if view == View::Neighbor {
        data["readRequest"] = db.route.request(row.read(db.root.id(), false));
    }
    // A long declaration name or escaped label must never hide an obligation
    // or stale proof. Reserve its state and exact read before adding labels.
    let fields = data.as_object_mut()?;
    fields.remove("scope"); // Replace the card preview with the exact scope.
    let labels = ["title", "area", "agent", "name"].map(|k| (k, fields.remove(k)));
    let mut item = Brief::new(data, cap)?;
    let scoped = item.text("scope", &row.record.scope);
    for (key, label) in labels {
        if let Some(value) = label {
            item.field(key, &value);
        }
    }
    if !independent
        && scoped
        && let Some(request) = retest(db, row)
    {
        item.field("retestRequest", &request);
    }
    if !independent && row.kind() == Kind::Proof {
        if row.reusable() {
            item.field("pin", &row.pin(db.root.id()));
        }
        if let Some(signature) = &row.facts.signature {
            item.text("signature", signature);
        }
        if row.facts.signature_truncated {
            item.field("signatureTruncated", &Value::Bool(true));
        }
    }
    // A conditional argument used as evidence still has obligations. Carry
    // exact reads for them without recursively inlining the whole graph.
    let pins = row.links().iter().filter(|p| !independent || p.hard());
    item.extend(
        "links",
        pins.map(|pin| reference(db, row, pin, independent)),
    );
    item.modules(row);
    if !independent {
        diagnostics(&mut item, row);
    }
    let fields = &row.record;
    if !scoped
        || fields
            .body
            .witness()
            .is_some_and(|w| !item.field("witness", w))
    {
        return Some(item.finish());
    }
    if row.facts.preview {
        item.omit();
    } else {
        item.text("formal", row.record.formal());
        item.text("content", &fields.content);
        if view == View::Review
            || (view == View::Input
                && row.record.formal().trim().is_empty()
                && fields.content.trim().is_empty())
        {
            item.text("title", &fields.title);
        }
        if row.facts.state != State::Stale
            && let Some(result) = &row.facts.result
        {
            if (!independent || result.status == Outcome::Finished)
                && let Some(output) = result.diagnostics.get("output")
            {
                item.optional("output", output);
            }
            if !independent {
                if let Some(error) = &result.error {
                    item.text("error", error);
                }
                for key in ["warning", "stderr"] {
                    if let Some(value) = result.diagnostics.get(key) {
                        item.optional(key, value);
                    }
                }
            }
        }
    }
    Some(item.finish())
}

// Each material pin already includes an exact read request. Inline a source
// only when its whole revision is available. Never substitute a newer head.
fn review_inputs(out: &mut Brief, db: &Index<'_>, focus: Row<'_>) {
    let mut seen = HashSet::new();
    for pin in focus.links().iter().filter(|l| l.hard()) {
        let id = pin.id.as_str();
        if id == db.root.id() || !seen.insert(id) {
            continue;
        }
        let Some(row) = db
            .by_id
            .get(id)
            .copied()
            .filter(|row| row.record.revision == pin.revision && !row.facts.preview)
        else {
            out.omit();
            continue;
        };
        let cap = out.left.saturating_sub(out.overhead("inputs"));
        let Some(input) = summary(db, row, View::Input, cap) else {
            out.omit();
            break;
        };
        out.push("inputs", input);
    }
}

// Decide whether to advance only after the actual changes have been rendered.
// A burst beyond the read window and a short response both use the same feed.
fn navigation(
    out: &mut Brief,
    q: &Query,
    db: &Index<'_>,
    changes: &[&crate::store::Event],
    overflow: bool,
    cursor: u64,
) {
    let complete = out.within(out.left / 2, |o| {
        changes.iter().all(|e| {
            let change = json!({
                "seq":e.seq,"id":e.id,"agent":e.agent,"status":e.status,
                "revision":e.revision,"readRequest":db.route.request(e.read_request())
            });
            o.push("changes", change)
        })
    });
    if overflow || !complete {
        out.omit();
    } else {
        out.data.as_object_mut().unwrap().remove("changesTruncated");
        if (q.detail || q.since.is_some() || db.scope.total > 1)
            && out.data.get("eventsRequest").is_none()
        {
            out.field(
                "eventsRequest",
                &db.route.request(events_request(db.root.id(), cursor)),
            );
        }
        let mut next = q.request();
        next["since"] = json!(cursor);
        out.field("nextRequest", &next);
    }
    if !q.detail && db.scope.total <= 1 && q.kind.is_none() && q.area.is_none() {
        return;
    }
    let mut browse = Query {
        op: crate::protocol::Op::Search,
        route: q.route,
        root: q.root.clone(),
        area: q.area.clone(),
        kind: q.kind.clone(),
        ..Query::default()
    };
    out.field("browseRequest", &browse.request());
    if q.kind.is_none() && db.scope.has_proofs {
        browse.kind = Some("proof".into());
        out.field("proofsRequest", &browse.request());
    }
}

fn objective(out: &mut Brief, db: &Index<'_>, q: &Query, focused: bool) {
    let root = db.root;
    if !q.review && !focused && db.root.facts.state == State::Open {
        if db.root.facts.revised {
            out.text("completion", "The current target differs from the opening Lean statement. Only the original objective can resolve this investigation.");
        } else if let Some(message) = db.root.facts.finish.and_then(|f| f.message()) {
            out.text("completion", message);
        } else if let Some((_, request)) = db
            .incoming(db.root.id())
            .iter()
            .filter_map(|(proof, _)| {
                Some((proof.checked(), proof.facts.finish?.request(&proof.record)?))
            })
            .max_by_key(|(checked, _)| *checked)
        {
            if request["op"] == "finalize" {
                out.text("completion", crate::protocol::COMPLETION);
            }
            out.field("finishRequest", &q.route.request(request));
        } else if q.since.is_none() {
            out.text("completion", crate::protocol::GOAL);
        }
    }
    out.text("target", root.record.formal());
    let title = &root.record.title;
    if root.record.revision > 1 {
        let original = db
            .route
            .request(read_pin(root.id(), root.id(), Some(1), q.review));
        out.field("originalRequest", &original);
    }
    if !title.is_empty() {
        let label = short(title, if q.budget() < 2048 { 40 } else { 150 });
        if *title != label {
            out.omit();
        }
        out.text("objective", &label);
    }
}

fn background(out: &mut Brief, db: &Index<'_>, q: &Query, focused: bool) {
    let root = db.root;
    // Background material may use at most half the space left for a focus.
    out.within(if focused { out.left / 2 } else { out.left }, |out| {
        if out.data["objective"] != root.record.content {
            out.text("problem", &root.record.content);
        }
        let uses = db.root.links().iter().filter(|l| l.rel == "uses");
        out.extend(
            "targetInputs",
            uses.map(|pin| reference(db, root, pin, q.review)),
        );
        out.modules(root);
    });
}

fn overview(
    out: &mut Brief,
    db: &Index<'_>,
    q: &Query,
    focus: Row<'_>,
    records: select::Selection<'_>,
) {
    if focus.id() == db.root.id() {
        if q.id.is_some() || focus.needs_attention() {
            diagnostics(out, focus);
        }
        let solutions = select::solutions(db).map(|proof| {
            let mut next = proof.pin(db.root.id());
            next["op"] = json!("export");
            json!({"id":proof.id(), "revision":proof.record.revision,
                "status":proof.facts.state.name(), "nextRequest":q.route.request(next)})
        });
        out.within(out.left / 2, |o| o.extend("solutions", solutions));
    }
    if !records.areas.is_empty() {
        out.field("areaCount", &json!(records.areas.len()));
        let link = |area: &str, count: usize| {
            json!({
                "area":area,"records":count,"contextRequest":q.route.request(json!({"op":"context","area":area,"root":db.root.id()}))
            })
        };
        // A single oversized name must not hide every smaller sibling.
        // A complete link needs the name twice, including in the request.
        let minimum = chars(&link("", 0));
        out.within(out.left / 2, |o| {
            for (name, count) in &records.areas {
                let room = o.left.saturating_sub(o.overhead("areas") + minimum) / 2;
                if room == 0 {
                    o.omit();
                    break;
                }
                if name.len() > room && name.chars().nth(room).is_some() {
                    o.omit();
                    continue;
                }
                o.push("areas", link(name, *count));
            }
        });
    }
    for (name, row) in records.evidence() {
        let room = out.left.saturating_sub(out.overhead(name));
        let cap = if q.detail { room } else { room.min(960) };
        if let Some(item) = summary(db, row, View::Neighbor, cap) {
            out.push(name, item);
        } else {
            out.omit();
            break;
        }
    }
}

fn dependent(db: &Index<'_>, r: Row<'_>, link: &super::Link) -> Value {
    json!({"id":r.id(),"revision":r.record.revision,"rel":link.rel,"input":link.id,
        "inputRevision":link.revision,"status":r.facts.state.name(),"readRequest":db.route.request(r.read(db.root.id(),false))})
}

// Reserve the continuation before filling the page. Only changes to the
// selected dependency network should interrupt an agent reading it.
fn dependents(
    q: &Query,
    db: &Index<'_>,
    focus: Row<'_>,
    data: &mut Value,
) -> Result<Option<Value>> {
    let rows = db.downstream(focus);
    let direct = rows.iter().take_while(|(_, l)| l.id == focus.id()).count();
    let unresolved = rows
        .iter()
        .filter(|(r, _)| !r.facts.state.complete())
        .count();
    let total = rows.len();
    data["impact"] = json!({"direct":direct,"downstream":total,"unresolved":unresolved});
    let paged = q.context_mode() == ContextMode::Dependents;
    let start = q.offset.unwrap_or(0).min(total);
    let root = db.root.id();
    let mut next = q
        .route
        .request(json!({"op":"context","root":root,"id":focus.id(),"offset":0}));
    if let Some(limit) = q.limit {
        next["limit"] = json!(limit);
    }
    if let Some(budget) = q.budget {
        next["budget"] = json!(budget);
    }
    let keys: Vec<_> = rows
        .iter()
        .map(|(r, l)| {
            (
                r.id(),
                r.record.revision,
                r.facts.state.name(),
                &l.id,
                &l.revision,
                &l.rel,
            )
        })
        .collect();
    let guard = crate::reading::page_guard((root, focus.id(), focus.record.revision, keys));
    if q.page_guard.as_ref().is_some_and(|old| *old != guard) {
        return Ok(Some(
            json!({"root":root,"status":"changed","restartRequest":next}),
        ));
    }
    next["pageGuard"] = json!(guard);
    next["offset"] = json!(total);
    let mut page = if paged {
        json!({"root":root,"id":focus.id(),"offset":start,"total":total,"dependents":[]})
    } else {
        std::mem::take(data)
    };
    let limit = if paged {
        q.limit.unwrap_or(100).min(100)
    } else {
        direct
    };
    if start < total {
        page["pageRequest"] = next;
    }
    let mut out =
        Brief::new(page, q.budget()).context("Increase budget to fit dependency navigation")?;
    let room = if paged { out.left } else { out.left / 4 };
    out.within(room, |o| {
        o.extend(
            "dependents",
            rows.into_iter()
                .skip(start)
                .take(limit)
                .map(|(r, l)| dependent(db, r, l)),
        )
    });
    let count = array(&out.data, "dependents").len();
    if start + count < total {
        ensure!(!paged || count > 0, "Increase budget to fit a dependent");
        out.data["pageRequest"]["offset"] = json!(start + count);
    } else {
        out.data.as_object_mut().unwrap().remove("pageRequest");
    }
    if paged {
        return Ok(Some(out.finish()));
    }
    *data = out.finish();
    Ok(None)
}

pub(super) fn context(q: &Query, db: &Index<'_>, events: &[crate::store::Event]) -> Result<Value> {
    if q.review {
        q.id()
            .context("Select a record by id for independent review")?;
    }
    let root = db.root;
    let focus = db.focus(q)?;
    if let Some(revision) = q.revision {
        let id = q.id()?;
        ensure!(
            focus.record.revision == revision,
            "{id} changed since revision {revision}. Read the requested revision with {} or select the new head explicitly.",
            read_pin(root.id(), id, Some(revision), q.review)
        );
    }
    let focused = focus.id() != db.root.id();
    let (older, events) = events.split_at(events.len().saturating_sub(super::CONTEXT_EVENTS));
    let overflow = !q.review
        && (q.detail || q.since.is_some())
        && older
            .last()
            .is_some_and(|event| event.seq.unwrap_or_default() > q.since.unwrap_or_default());
    let cursor = events
        .last()
        .and_then(|e| e.seq.map(|seq| seq as u64))
        .unwrap_or(0)
        .max(q.since.unwrap_or(0) as u64);
    // A proof can refer to an older objective. Omit the new question from
    // independent review and point at the exact revision in that case.
    let historical = focus.links().iter().find(|p| {
        q.review && p.id == db.root.id() && p.hard() && p.revision != db.root.record.revision
    });
    let revision = historical.map_or(root.record.revision, |p| p.revision);
    let mut data = json!({"root":root.id(),"revision":revision,
        "readRequest":db.route.request(focus.read(root.id(),q.review))});
    if focused {
        data["objectiveRequest"] =
            db.route
                .request(read_pin(root.id(), root.id(), Some(revision), q.review));
        // Reserve a revision-bound focus even if the question fills the budget.
        data["focus"] = focus.identity();
        data["focus"]["truncated"] = json!(true);
    }
    if q.review {
        data["review"] = json!(true);
    } else {
        data["status"] = root.facts.state.name().into();
        data["cursor"] = json!(cursor);
        if (q.detail || q.since.is_some()) && events.last().is_some_and(|event| event.seq > q.since)
        {
            // Reserve the recovery link and flag before allocating optional fields.
            data["eventsRequest"] = db.route.request(events_request(
                root.id(),
                q.since.unwrap_or_default() as u64,
            ));
            data["changesTruncated"] = json!(true);
        }
        if q.area.is_none() {
            data["total"] = json!(db.scope.total);
        }
        root.validation(&mut data);
        if root.facts.revised {
            data["revised"] = true.into();
        }
        if q.id.is_some()
            && let Some(page) = dependents(q, db, focus, &mut data)?
        {
            return Ok(page);
        }
    }

    let mut out =
        Brief::new(data, q.budget()).context("Increase budget to fit the requested identifiers")?;
    let records = (!q.review).then(|| select::records(q, db, focus, events));
    if historical.is_some() {
        out.omit();
    } else {
        objective(&mut out, db, q, focused);
        if let Some(records) = &records {
            out.within(out.left / 2, |o| {
                navigation(o, q, db, &records.changes, overflow, cursor)
            });
        }
        background(&mut out, db, q, focused);
    }
    if focused {
        let view = if q.review { View::Review } else { View::Focus };
        let cap = out.left + chars(&out.data["focus"]);
        if let Some(item) = summary(db, focus, view, cap) {
            out.left = cap - chars(&item);
            out.data["focus"] = item;
        }
        if out.data["focus"]["truncated"] == true {
            out.omit();
        }
    }
    if let Some(records) = records {
        overview(&mut out, db, q, focus, records);
    } else {
        review_inputs(&mut out, db, focus);
    }
    debug_assert!(chars(&out.data) <= q.budget());
    Ok(out.data)
}
