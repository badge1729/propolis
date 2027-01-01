//! Listing an investigation needs only its title and provenance. Only opening
//! the selected investigation may require its full statement and evidence.
use super::Store;
use crate::Record;
use anyhow::{Result, ensure};
use serde::Deserialize;

pub(crate) enum Roots {
    Empty,
    One(String),
    Multiple,
}

impl Roots {
    pub fn required(self) -> Result<String> {
        match self {
            Self::One(root) => Ok(root),
            Self::Empty => anyhow::bail!("Use open with an objective before writing or reading"),
            Self::Multiple => anyhow::bail!("Select an investigation with root, using list"),
        }
    }
}

#[derive(Default, Deserialize, serde::Serialize)]
pub(crate) struct Investigation {
    #[serde(skip_serializing)]
    pub root: String,
    pub id: String,
    pub revision: i64,
    pub title: String,
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub updated: String,
}

impl Store {
    /// A bound session needs a single indexed lookup. Two rows suffice to
    /// establish ambiguity when no investigation was supplied.
    pub(crate) fn select_root(&self, requested: Option<&str>) -> Result<Roots> {
        if let Some(id) = requested {
            ensure!(
                self.db
                    .prepare_cached("SELECT 1 FROM heads WHERE root=?1 AND id=?1")?
                    .exists([id])?,
                "Unknown investigation. Use list."
            );
            return Ok(Roots::One(id.into()));
        }
        let mut stmt = self
            .db
            .prepare_cached("SELECT id FROM heads WHERE id=root LIMIT 2")?;
        let mut rows = stmt.query([])?;
        let Some(first) = rows.next()? else {
            return Ok(Roots::Empty);
        };
        let id = first.get(0)?;
        Ok(if rows.next()?.is_some() {
            Roots::Multiple
        } else {
            Roots::One(id)
        })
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

    pub(super) fn summary(&self, row: &rusqlite::Row<'_>) -> Result<Investigation> {
        let summary: Investigation = self.unpack(row.get_ref("summary")?.as_str()?)?;
        ensure!(
            summary.id == summary.root
                && summary.id == row.get_ref("root")?.as_str()?
                && summary.revision == row.get::<_, i64>("head")?,
            "Investigation summary identity mismatch"
        );
        Ok(summary)
    }

    pub(crate) fn catalog(&self) -> Result<Vec<Investigation>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT h.root,h.revision AS head,coalesce(h.preview,r.data) AS summary
             FROM heads h JOIN records r USING(root,id,revision)
             WHERE h.id=h.root ORDER BY r.rowid",
        )?;
        let mut rows = stmt.query([])?;
        let mut roots = Vec::new();
        while let Some(row) = rows.next()? {
            roots.push(self.summary(row)?);
        }
        Ok(roots)
    }
}
