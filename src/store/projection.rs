//! Bounded head previews for browsing. The original revision remains the only
//! input to edits, execution, verification, historical reads and exports.
use super::Store;
use crate::{
    Kind, Record,
    model::{Detail, Facts, Graph, ViewRecord},
    protocol::{ContextMode, Op, Query},
    views::Search,
};
use anyhow::{Result, ensure};
use rusqlite::params;
use serde_json::{Value, json};
use std::collections::HashMap;

// Pull direct references into an area's index even if they are outside the
// area. Include competing proofs of selected statements, then follow every
// live input transitively so a truncated query never invents a stale pin.
fn closure(visible: &str) -> String {
    let selected = super::selection(
        "SELECT id FROM neighbors
         UNION SELECT i.subject FROM neighbors n CROSS JOIN head_inputs i
             ON i.root=?1 AND i.input=n.id AND i.verdict=1",
    );
    format!(
        "{visible}, neighbors(id) AS (
        SELECT id FROM visible
        UNION SELECT i.input FROM visible v CROSS JOIN head_inputs i
             ON i.root=?1 AND i.subject=v.id
    ), {selected}"
    )
}

// Page guards cover the transitive consumer set. Restrict the projection
// to that set plus its inputs and competing proofs for exact status.
const AFFECTED: &str = "
WITH RECURSIVE affected(id) AS (
    SELECT ?3 UNION
    SELECT i.subject FROM affected a CROSS JOIN head_inputs i ON i.root=?1 AND i.input=a.id AND i.verdict>=0
)";

// Context also shows direct citations in both directions, and tests
// on the same claims. Only the impact traversal follows consumers recursively.
const FOCUS: &str = "
visible(id) AS (
    SELECT ?1 UNION SELECT id FROM affected
    UNION SELECT input FROM head_inputs WHERE root=?1 AND subject=?3
    UNION SELECT subject FROM head_inputs WHERE root=?1 AND input=?3
    UNION SELECT t.subject FROM head_inputs f
        CROSS JOIN heads h ON h.root=f.root AND h.id=f.input AND h.kind='statement'
        CROSS JOIN head_inputs t ON t.root=f.root AND t.input=f.input AND t.verdict=0
        WHERE f.root=?1 AND f.subject=?3 AND f.verdict>=0
)";

// Browsing uses creation/edit order. Select the page prefix first to keep
// the existing guard valid, then project only those heads and their inputs.
const BROWSE: &str = "
WITH RECURSIVE visible(id) AS (
    SELECT ?1 UNION SELECT id FROM (
        SELECT h.id FROM heads h JOIN records r USING(root,id,revision)
        WHERE h.root=?1 AND (?5 IS NULL OR h.kind=?5)
        ORDER BY r.rowid DESC LIMIT ?6
    )
)";

impl Store {
    pub(crate) fn scope(&self, root: &str) -> Result<crate::views::Scope> {
        Ok(self.db.query_row(
            "SELECT count(*), EXISTS(SELECT 1 FROM heads WHERE root=?1 AND kind='proof')
             FROM heads WHERE root=?1",
            [root],
            |row| {
                Ok(crate::views::Scope {
                    total: row.get::<_, i64>(0)? as usize,
                    has_proofs: row.get(1)?,
                })
            },
        )?)
    }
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

    /// Only Lean results from this service epoch can confer live status.
    pub(crate) fn has_checks(&self, epoch: &str, root: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE lane='lean'
              AND json_extract(metadata,'$.scratch') IS NOT 1
              AND json_extract(metadata,'$.epoch')=?1 AND root=?2)",
            params![epoch, root],
            |row| row.get(0),
        )?)
    }

    // A one-card update is valid only when neither the old nor the new
    // document affects any other card. Fall back to a snapshot if the
    // previous links would require opening a historical attachment.
    pub(crate) fn isolated_document(
        &self,
        root: &str,
        id: &str,
        q: &Query,
    ) -> Result<Option<Value>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT r.root,r.id,r.revision,r.version,coalesce(h.preview,r.data)
             FROM heads h JOIN records r USING(root,id,revision)
             LEFT JOIN records p ON p.root=r.root AND p.id=r.id AND p.revision=r.revision-1
             WHERE h.root=?1 AND h.id=?2
               AND NOT EXISTS(SELECT 1 FROM head_inputs WHERE root=?1 AND input=?2)
               AND (r.revision=1 OR r.version<r.revision OR
                    CASE WHEN p.data NOT LIKE '#%' THEN
                      json_extract(p.data,'$.kind')='note' AND json_array_length(p.data,'$.links')=0
                    END)",
        )?;
        let mut rows = stmt.query([root, id])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let record = self.decode_record(row)?;
        if record.kind() != Kind::Document || !record.links.is_empty() {
            return Ok(None);
        }
        let item = ViewRecord {
            facts: Facts::new(record.kind()),
            record,
        };
        Ok(Some(crate::views::document_summary(q, &item)?))
    }

    pub(crate) fn view_rows(
        &self,
        root: &str,
        q: &Query,
        session: Option<crate::model::Live<'_>>,
    ) -> Result<Vec<ViewRecord>> {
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
        let browse = q.browse_prefix();
        // Keep the root and the full input closure. Predicates on state or text
        // still run after resolution, so filtering never changes a proof verdict.
        let kind = q
            .kind
            .as_deref()
            .filter(|s| !s.is_empty() && matches!(q.op, Op::Search | Op::Library));
        let mode = q.context_mode();
        let cte = if mode == ContextMode::Review {
            // Only the question and the selected source need reviewing. Their
            // dependencies determine staleness, never their consumers.
            let inputs = super::selection(
                "SELECT ?1 UNION SELECT ?3 UNION SELECT input FROM head_inputs
                 WHERE root=?1 AND subject=?1",
            );
            format!("WITH RECURSIVE {inputs}")
        } else if mode == ContextMode::Dependents {
            let inputs = super::selection("SELECT ?1 UNION SELECT id FROM affected");
            format!("{AFFECTED}, {inputs}")
        } else if mode == ContextMode::Focus {
            closure(&format!("{AFFECTED}, {FOCUS}"))
        } else if browse.is_some() {
            closure(BROWSE)
        } else if area.is_some() || kind.is_some() {
            let filter = match (area.is_some(), kind.is_some()) {
                (true, true) => "kind=?5 AND area IN (SELECT value FROM json_each(?2))",
                (_, true) => "kind=?5",
                _ => "area IN (SELECT value FROM json_each(?2))",
            };
            closure(&format!(
                "WITH RECURSIVE visible(id) AS (
                    SELECT ?1 UNION SELECT id FROM heads WHERE root=?1 AND {filter}
                )"
            ))
        } else {
            String::new()
        };
        let source = if cte.is_empty() {
            "heads h"
        } else {
            "selected s CROSS JOIN heads h ON h.id=s.id"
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
        let mut rows = if let Some(limit) = browse {
            query.query(params![
                root,
                area,
                focus,
                context.then_some(root),
                kind,
                i64::try_from(limit)?
            ])?
        } else if let Some(kind) = kind {
            query.query(params![root, area, focus, context.then_some(root), kind])?
        } else {
            query.query(params![root, area, focus, context.then_some(root)])?
        };
        let mut previews = Vec::new();
        let mut records = Vec::new();
        while let Some(row) = rows.next()? {
            let r = self.decode_record(row)?;
            if row.get::<_, bool>(5)? {
                previews.push(records.len());
            }
            records.push(r);
        }
        let graph = Graph::new(records);
        let mut rows = graph.view(self, session, q)?;
        // Projection preserves head order. Indexes avoid copying every ID.
        for i in previews {
            rows[i].facts.preview = true;
        }
        if q.review {
            let inputs: HashMap<_, _> = rows
                .iter()
                .find(|r| Some(r.id()) == focus)
                .into_iter()
                .flat_map(|r| &r.record.links)
                .filter(|l| l.hard())
                .map(|l| (l.id.clone(), l.revision))
                .collect();
            let mut remaining = q.budget();
            for row in &mut rows {
                if row.facts.preview
                    && remaining > 0
                    && inputs.get(row.id()) == Some(&row.record.revision)
                    && let Some(full) = self.detail(row, Some(&mut remaining))?
                {
                    row.expand(full)?;
                }
            }
        }
        Ok(rows)
    }

    pub(crate) fn search(
        &self,
        root: &str,
        search: &mut Search<'_>,
        session: Option<crate::model::Live<'_>>,
    ) -> Result<()> {
        let rows = self.view_rows(root, search.q, session)?;
        let q = search.q;
        let total = if q.browse_prefix().is_some() {
            Some(self.db.query_row(
                "SELECT count(*) FROM heads WHERE root=?1 AND (?2 IS NULL OR kind=?2)",
                params![root, q.kind],
                |row| Ok(row.get::<_, i64>(0)? as usize),
            )?)
        } else {
            None
        };
        search.scan(rows, total, |row| self.detail(row, None))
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
    fn detail(&self, row: &ViewRecord, review: Option<&mut usize>) -> Result<Option<Detail>> {
        let r = self.record(&row.record.root, row.id(), row.record.revision)?;
        ensure!(
            r.version == row.record.version,
            "Expanded record version mismatch"
        );
        let facts = &row.facts;
        let mut signature = None;
        let mut result = None;
        if r.kind() == Kind::Program
            && let Some(job) = &facts.job
            && job.outcome.is_some()
        {
            result = Some(Box::new(self.job(&job.id, false)?.take_result()?));
        }
        if let Some(remaining) = review {
            let output = result
                .as_ref()
                .and_then(|receipt| receipt.diagnostics.get("output"));
            let size = crate::reading::string_chars(&r.content)
                + crate::reading::string_chars(r.formal())
                + output.map_or(0, crate::reading::chars);
            let Some(left) = remaining.checked_sub(size) else {
                return Ok(None);
            };
            *remaining = left;
        } else if r.kind() == Kind::Proof && facts.signature_truncated {
            signature = Some(crate::lean::theorem_signature(
                &r.lean_name(),
                &self.pinned_proposition(&r)?,
            ));
        }
        Ok(Some(Detail {
            content: r.content,
            body: r.body,
            result,
            signature,
        }))
    }
}
