//! Listing an investigation needs only its title and provenance. Only opening
//! the selected investigation may require its full statement and evidence.
use super::Store;
use crate::Record;
use anyhow::{Result, ensure};
use rusqlite::params;
use serde::Deserialize;

#[derive(Default, Deserialize)]
pub(crate) struct Investigation {
    pub id: String,
    pub revision: i64,
    pub title: String,
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub updated: String,
}

impl Store {
    pub(super) fn index_catalog(&self) -> Result<()> {
        let indexed: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('heads') WHERE name='objective')",
            [],
            |r| r.get(0),
        )?;
        if !indexed {
            self.db
                .execute_batch("ALTER TABLE heads ADD COLUMN objective TEXT")?;
        }
        let mut update = self
            .db
            .prepare("UPDATE heads SET objective=?2 WHERE root=?1 AND id=root")?;
        for root in self.root_summaries(true)? {
            update.execute(params![root.id, root.title.trim()])?;
        }
        self.db.execute_batch(
            "CREATE INDEX IF NOT EXISTS by_objective ON heads(objective) WHERE id=root",
        )?;
        Ok(())
    }

    /// Resolve ambiguity before fetching any payload. The caller holds the
    /// writer lock through creation if there is no match.
    pub(crate) fn by_title(&self, title: &str, distinct: bool) -> Result<Option<Record>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT root,revision FROM heads WHERE id=root AND objective=?1 LIMIT 2",
        )?;
        let mut rows = stmt.query([title])?;
        let Some(row) = rows.next()? else {
            if !distinct {
                self.check_similar_titles(title)?;
            }
            return Ok(None);
        };
        let id: String = row.get(0)?;
        let revision = row.get(1)?;
        ensure!(
            rows.next()?.is_none(),
            "Multiple investigations share this objective. Use list and send context with the selected root."
        );
        let record = self.record(&id, &id, revision)?;
        ensure!(
            record.title.trim() == title,
            "Investigation title index mismatch"
        );
        Ok(Some(record))
    }

    // A folded title is a suggestion, never an identity. In particular,
    // capitalization can distinguish mathematical symbols.
    fn check_similar_titles(&self, title: &str) -> Result<()> {
        let key = |s: &str| crate::model::area::key(s.trim_end_matches(['?', '？']));
        let wanted = key(title);
        let mut stmt = self
            .db
            .prepare_cached("SELECT root,objective FROM heads WHERE id=root")?;
        let mut rows = stmt.query([])?;
        let mut matches = Vec::new();
        while let Some(row) = rows.next()? {
            let candidate: String = row.get(1)?;
            if key(&candidate) == wanted {
                matches.push(serde_json::json!({"title":candidate.chars().take(96).collect::<String>(), "root":row.get::<_,String>(0)?}));
                if matches.len() == 3 {
                    break;
                }
            }
        }
        ensure!(
            matches.is_empty(),
            "Similar investigations: {}. Resume with --root UUID or send context with root. For a separate question use --distinct or distinct:true.",
            serde_json::Value::Array(matches)
        );
        Ok(())
    }

    pub(crate) fn catalog(&self) -> Result<Vec<Investigation>> {
        // A read-only viewer can still encounter a pre-preview database.
        let schema: i64 = self
            .db
            .pragma_query_value(None, "user_version", |r| r.get(0))?;
        self.root_summaries(schema >= 3)
    }

    fn root_summaries(&self, previews: bool) -> Result<Vec<Investigation>> {
        let value = if previews {
            "coalesce(h.preview,r.data)"
        } else {
            "r.data"
        };
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT h.id,h.revision,{value}
             FROM heads h JOIN records r USING(root,id,revision)
             WHERE h.id=h.root ORDER BY r.rowid"
        ))?;
        let mut rows = stmt.query([])?;
        let mut roots = Vec::new();
        while let Some(row) = rows.next()? {
            let summary: Investigation = self.unpack(row.get_ref(2)?.as_str()?)?;
            ensure!(
                summary.id == row.get_ref(0)?.as_str()?
                    && summary.revision == row.get::<_, i64>(1)?,
                "Investigation summary identity mismatch"
            );
            roots.push(summary);
        }
        Ok(roots)
    }
}
