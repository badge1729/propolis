//! Bounded head previews for browsing. The original revision remains the only
//! input to edits, execution, verification, historical reads and exports.
use super::Store;
use crate::{
    Kind, Record,
    model::{Graph, is_material},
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
const AREA: &str = "
WITH RECURSIVE
visible(id) AS (
  SELECT ?1 UNION SELECT id FROM heads WHERE root=?1 AND area IN (SELECT value FROM json_each(?2))
),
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
    ON i.root=?1 AND i.subject=s.id
)";

// Page guards cover the transitive consumer set. Restrict the projection
// to that set plus its inputs and competing proofs for exact status.
const IMPACT: &str = "
WITH RECURSIVE affected(id) AS (
    SELECT ?3 UNION
    SELECT i.subject FROM affected a CROSS JOIN head_inputs i ON i.root=?1 AND i.input=a.id
), selected(id) AS (
    SELECT ?1 UNION SELECT id FROM affected
    UNION SELECT i.input FROM selected s CROSS JOIN head_inputs i
        ON i.root=?1 AND i.subject=s.id
)";

impl Store {
    /// Small inline records need no duplicate representation. A preview of a
    /// large object always lives in SQLite, so overview reads avoid blob I/O.
    pub(super) fn preview(r: &Record, data: &str) -> Result<Option<String>> {
        if !data.starts_with('#')
            && r.content.len() <= 512
            && r.formal.len() <= 512
            && r.legacy_result.is_none()
        {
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
        if let Some(old) = row.get_mut("legacy_result") {
            *old = json!({"status":old["status"]});
        }
        // Witnesses are already bounded at write time. Keep the exact case.
        Ok(Some(serde_json::to_string(&row)?))
    }

    /// Called inside schema migration. Validate every full head before
    /// indexing it. Do not trust or modify any historical object.
    pub(super) fn index_previews(&self) -> Result<()> {
        let mut select = self.db.prepare(
            "SELECT h.root, h.id, h.revision, r.version, r.data
             FROM heads h LEFT JOIN records r USING(root,id,revision) ORDER BY h.rowid",
        )?;
        let mut update = self
            .db
            .prepare("UPDATE heads SET area=?3, preview=?4 WHERE root=?1 AND id=?2")?;
        let mut rows = select.query([])?;
        while let Some(row) = rows.next()? {
            let r = self.decode_record(row)?;
            let preview = Self::preview(&r, row.get_ref(4)?.as_str()?)?;
            update.execute(params![r.root, r.id, r.area, preview])?;
        }
        Ok(())
    }

    pub(crate) fn persistent(&self) -> bool {
        self.legacy_objects.is_some()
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

    pub(crate) fn view_rows(
        &self,
        root: &str,
        q: &Query,
        session: Option<crate::model::Live<'_>>,
    ) -> Result<Vec<Value>> {
        if self
            .db
            .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?
            < 3
        {
            // Schema 2 observers can inspect existing records without a migration.
            return Graph::new(self.heads(root)?).view(self, session, None, None);
        }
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
        let (cte, source) = if page {
            (IMPACT, "selected s CROSS JOIN heads h ON h.id=s.id")
        } else if area.is_some() {
            (AREA, "selected s CROSS JOIN heads h ON h.id=s.id")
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
        let mut rows = query.query(params![root, area, focus, context.then_some(root)])?;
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
        if q.op == Op::Snapshot {
            return graph.snapshot_rows(self, session, &previews);
        }
        let mut rows = graph.view(self, session, Some(&previews), focus)?;
        if q.review
            && let Some(focus) = focus
        {
            // An independent reader needs the actual material inputs,
            // including the output of a small program with a large result.
            let inputs: HashMap<_, _> = rows
                .iter()
                .find(|r| r["id"] == focus)
                .and_then(|r| r["links"].as_array())
                .into_iter()
                .flatten()
                .filter(|l| l["rel"].as_str().is_some_and(is_material))
                .filter_map(|l| Some((l["id"].as_str()?.to_owned(), l["revision"].as_i64()?)))
                .collect();
            let mut remaining = q.budget();
            for row in &mut rows {
                if row["preview"] == true
                    && remaining > 0
                    && let Some(&revision) = row["id"].as_str().and_then(|id| inputs.get(id))
                    && row["revision"] == revision
                {
                    let exact = self.expand(row, q)?;
                    let size = ["/content", "/formal", "/result/output"]
                        .iter()
                        .filter_map(|p| exact.pointer(p))
                        .map(crate::reading::chars)
                        .sum();
                    if let Some(left) = remaining.checked_sub(size) {
                        remaining = left;
                        *row = exact;
                    }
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
        search.scan(&rows, |row| self.expand(row, q))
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
            Ok(claim.formal)
        })
    }

    // Restore only fields elided by the preview, preserving the status,
    // verdicts and pins computed from this same SQLite snapshot.
    fn expand(&self, summary: &Value, q: &Query) -> Result<Value> {
        let r = self.record(
            summary["root"]
                .as_str()
                .context("Missing investigation ID")?,
            summary["id"].as_str().context("Missing record ID")?,
            summary["revision"].as_i64().context("Missing revision")?,
        )?;
        let mut row = summary.clone();
        row.as_object_mut()
            .context("Missing record")?
            .remove("preview");
        if !q.review && r.kind == Kind::Proof && summary["signatureTruncated"] == true {
            // Only the ranker sees the large signature, one candidate at a time.
            row["signature"] =
                crate::lean::theorem_signature(&r.lean_name(), &self.pinned_proposition(&r)?)
                    .into();
        }
        row["content"] = r.content.into();
        row["formal"] = r.formal.into();
        if let Some(result) = r.legacy_result {
            if !row["job"].is_object() {
                row["result"] = result.clone();
            }
            row["legacy_result"] = result;
        }
        if r.kind == Kind::Program
            && row["job"]["outcome"].is_string()
            && let Some(job) = row["job"]["id"].as_str()
        {
            row["result"] = self.job(job, false)?["result"].take();
        }
        Ok(row)
    }
}
