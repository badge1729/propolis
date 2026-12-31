//! Bounded head previews for browsing. The original revision remains the only
//! input to edits, execution, verification, historical reads and exports.
use super::Store;
use crate::{
    Kind, Record,
    model::Graph,
    protocol::{Op, Query},
    views::Search,
};
use anyhow::{Context, Result, ensure};
use rusqlite::params;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

// Pull direct references into an area's index even if they are outside the
// area. Include competing proofs of selected statements, then follow every
// live input transitively so a truncated query never invents a stale pin.
const CLOSURE: &str = "
neighbors(id) AS (
  SELECT id FROM visible
  UNION
  SELECT json_extract(link.value,'$.id')
    FROM visible v CROSS JOIN heads h ON h.root=?1 AND h.id=v.id
    CROSS JOIN records r ON r.root=h.root AND r.id=h.id AND r.revision=h.revision
    CROSS JOIN json_each(coalesce(h.preview,r.data),'$.links') link
),
selected(id) AS (
  SELECT id FROM neighbors
  UNION
  SELECT i.subject FROM neighbors n CROSS JOIN head_inputs i
    ON i.root=?1 AND i.input=n.id AND i.verdict=1
  UNION
  SELECT i.input FROM selected s CROSS JOIN head_inputs i
    ON i.root=?1 AND i.subject=s.id AND i.verdict>=0
)";

// Page guards cover the transitive consumer set. Restrict the projection
// to that set plus its inputs and competing proofs for exact status.
const IMPACT: &str = "
WITH RECURSIVE affected(id) AS (
    SELECT ?3 UNION
    SELECT i.subject FROM affected a CROSS JOIN head_inputs i ON i.root=?1 AND i.input=a.id AND i.verdict>=0
), selected(id) AS (
    SELECT ?1 UNION SELECT id FROM affected
    UNION SELECT i.input FROM selected s CROSS JOIN head_inputs i
        ON i.root=?1 AND i.subject=s.id AND i.verdict>=0
)";

impl Store {
    /// Small inline records need no duplicate representation. A preview of a
    /// large object always lives in SQLite, so overview reads avoid blob I/O.
    pub(super) fn preview(r: &Record, data: &str) -> Result<Option<String>> {
        if !data.starts_with('#') && r.content.len() <= 512 && r.formal().len() <= 512 {
            return Ok(None);
        }
        let mut row = serde_json::to_value(r)?;
        for key in ["content", "formal"] {
            if let Some(s) = row[key].as_str()
                && s.len() > 512
            {
                // A fragment of a formal proposition can change its meaning.
                // Keep formal/nonformal identity for frozen-input semantics.
                row[key] = if key == "formal" {
                    json!(if s.trim().is_empty() { "" } else { "…" })
                } else {
                    json!(format!("{}…", &s[..s.floor_char_boundary(512)]))
                };
            }
        }
        // Witnesses are already bounded at write time. Keep the exact case.
        Ok(Some(serde_json::to_string(&row)?))
    }

    pub(crate) fn persistent(&self) -> bool {
        self.db.path().is_some_and(|p| !p.is_empty())
    }

    /// Only Lean results from this service epoch can confer live status.
    pub(crate) fn has_checks(&self, epoch: &str, root: Option<&str>) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE lane='lean'
              AND json_extract(metadata,'$.scratch') IS NOT 1
              AND json_extract(metadata,'$.epoch')=?1 AND (?2 IS NULL OR root=?2))",
            params![epoch, root],
            |row| row.get(0),
        )?)
    }

    // A standalone document cannot change another card. An incoming pin,
    // even a citation, can change presentation on the referring card.
    pub(crate) fn isolated_document(
        &self,
        root: &str,
        id: &str,
        q: &Query,
    ) -> Result<Option<Value>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT r.root,r.id,r.revision,r.version,coalesce(h.preview,r.data),h.preview IS NOT NULL
             FROM heads h JOIN records r USING(root,id,revision) WHERE h.root=?1 AND h.id=?2"
        )?;
        let mut rows = stmt.query([root, id])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let record = self.decode_record(row)?;
        if record.kind() != Kind::Document || !record.links.is_empty() {
            return Ok(None);
        }
        if record.revision > 1
            && self
                .db
                .prepare_cached("SELECT 1 FROM head_inputs WHERE root=?1 AND input=?2 LIMIT 1")?
                .exists([root, id])?
        {
            return Ok(None);
        }
        let mut previews = HashSet::new();
        if row.get::<_, bool>(5)? {
            previews.insert(id.to_owned());
        }
        let graph = Graph::new(vec![record]);
        let Some(projected) = graph.view(self, None, Some(&previews), q)?.pop() else {
            return Ok(None);
        };
        Ok(Some(crate::views::document_summary(
            q,
            &projected.into_view()?,
        )?))
    }

    pub(crate) fn view_rows(
        &self,
        root: &str,
        q: &Query,
        session: Option<crate::model::Live<'_>>,
    ) -> Result<Vec<crate::model::ViewRecord>> {
        let context = q.op == Op::Context;
        let focus = context.then(|| q.id.as_deref().unwrap_or(root));
        let filter = q
            .area
            .as_ref()
            .filter(|_| (context || matches!(q.op, Op::Search | Op::Library)) && q.id.is_none());
        // Match distinct labels in Rust, then use heads_by_area for exact
        // lookups. Wildcards in a mathematical label have no SQL meaning.
        let area = if let Some(filter) = filter {
            let mut names = self
                .db
                .prepare_cached("SELECT DISTINCT area FROM heads WHERE root=?1 AND area<>''")?;
            let mut matching = Vec::new();
            let mut rows = names.query([root])?;
            while let Some(row) = rows.next()? {
                let name = row.get_ref(0)?.as_str()?;
                if filter.contains(name) {
                    matching.push(name.to_owned());
                }
            }
            Some(serde_json::to_string(&matching)?)
        } else {
            None
        };
        let page = context
            && !q.review
            && q.id.is_some()
            && (q.limit.is_some() || q.offset.is_some() || q.page_guard.is_some());
        // Keep the root and the full input closure. Predicates on state or text
        // still run after resolution, so filtering never changes a proof verdict.
        let kind = q
            .kind
            .as_deref()
            .filter(|s| !s.is_empty() && matches!(q.op, Op::Search | Op::Library));
        let subset;
        let (cte, source) = if page {
            (IMPACT, "selected s CROSS JOIN heads h ON h.id=s.id")
        } else if area.is_some() || kind.is_some() {
            let filter = match (area.is_some(), kind.is_some()) {
                (true, true) => "kind=?5 AND area IN (SELECT value FROM json_each(?2))",
                (_, true) => "kind=?5",
                _ => "area IN (SELECT value FROM json_each(?2))",
            };
            subset = format!(
                "WITH RECURSIVE visible(id) AS (
                SELECT ?1 UNION SELECT id FROM heads WHERE root=?1 AND {filter}
            ), {CLOSURE}"
            );
            (
                subset.as_str(),
                "selected s CROSS JOIN heads h ON h.id=s.id",
            )
        } else {
            ("", "heads h")
        };
        let mut query = self.db.prepare_cached(&format!(
            "{cte}
             SELECT r.root, r.id, r.revision, r.version,
                CASE WHEN h.id=?3 OR h.id=?4 THEN r.data ELSE coalesce(h.preview,r.data) END,
                h.preview IS NOT NULL AND h.id IS NOT ?3 AND h.id IS NOT ?4
             FROM {source} CROSS JOIN records r ON r.root=h.root
                AND r.id=h.id AND r.revision=h.revision
             WHERE h.root=?1 ORDER BY r.rowid"
        ))?;
        let mut rows = if let Some(kind) = kind {
            query.query(params![root, area, focus, context.then_some(root), kind])?
        } else {
            query.query(params![root, area, focus, context.then_some(root)])?
        };
        let mut previews = HashSet::new();
        let mut records = Vec::new();
        while let Some(row) = rows.next()? {
            let r = self.decode_record(row)?;
            if row.get::<_, bool>(5)? {
                previews.insert(r.id.clone());
            }
            records.push(r);
        }
        let graph = Graph::new(records);
        let rows = graph.view(self, session, Some(&previews), q)?;
        let inputs: HashMap<_, _> = focus
            .filter(|_| q.review)
            .map(|id| graph.get(id))
            .transpose()?
            .into_iter()
            .flat_map(|r| &r.links)
            .filter(|l| l.hard())
            .map(|l| (l.id.as_str(), l.revision))
            .collect();
        let mut remaining = q.budget();
        rows.into_iter()
            .map(|row| {
                let expand = row.preview
                    && remaining > 0
                    && inputs.get(row.record.id.as_str()) == Some(&row.record.revision);
                let mut data = row.into_view()?;
                if expand {
                    self.expand(&mut data, q, &mut remaining)?;
                }
                Ok(data)
            })
            .collect()
    }

    pub(crate) fn search(
        &self,
        root: &str,
        search: &mut Search<'_>,
        session: Option<crate::model::Live<'_>>,
    ) -> Result<()> {
        let rows = self.view_rows(root, search.q, session)?;
        let q = search.q;
        let mut remaining = usize::MAX;
        search.scan(rows, |row| self.expand(row, q, &mut remaining))
    }

    /// Reconstruct an exact proof type without substituting newer statements
    /// or loading unrelated helpers and receipts.
    pub(crate) fn pinned_proposition(&self, proof: &Record) -> Result<String> {
        proof.proposition_with(|pin| {
            let claim = self.record(&proof.root, &pin.id, pin.revision)?;
            ensure!(
                claim.is_goal() && claim.version == pin.version,
                "Mismatched claim {} at revision {}",
                pin.id,
                pin.revision
            );
            Ok(claim.formal().to_owned())
        })
    }

    // Restore only fields elided by the preview, preserving the status,
    // verdicts and pins computed from this same SQLite snapshot.
    fn expand(
        &self,
        summary: &mut crate::model::ViewRecord,
        q: &Query,
        remaining: &mut usize,
    ) -> Result<()> {
        let facts = &summary.facts;
        let r = self.record(
            &facts.root,
            &facts.id,
            facts.revision.context("Missing revision")?,
        )?;
        ensure!(
            r.kind() == summary.kind && Some(r.version) == facts.version,
            "Expanded record identity mismatch"
        );
        let mut result = None;
        if r.kind() == Kind::Program
            && let Some(job) = &facts.job
            && job.outcome.is_some()
        {
            result = Some(Box::new(self.job(&job.id, false)?.take_result()?));
        }
        if q.review {
            let output = result
                .as_ref()
                .and_then(|receipt| receipt.diagnostics.get("output"));
            let size = crate::reading::string_chars(&r.content)
                + crate::reading::string_chars(r.formal())
                + output.map_or(0, crate::reading::chars);
            let Some(left) = remaining.checked_sub(size) else {
                return Ok(());
            };
            *remaining = left;
        }
        if !q.review && r.kind() == Kind::Proof && facts.signature_truncated {
            summary.fields.signature = Some(crate::lean::theorem_signature(
                &r.lean_name(),
                &self.pinned_proposition(&r)?,
            ));
        }
        if r.is_goal() {
            summary.fields.body = r.body;
        }
        summary.fields.content = r.content;
        if let Some(result) = result {
            summary.fields.result = Some(result);
        }
        summary.facts.preview = false;
        Ok(())
    }
}
