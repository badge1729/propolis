//! New objects participate in the same SQLite transaction as their references.
use super::{Store, digest};
use anyhow::{Context, Result, ensure};
use rusqlite::params;
use serde::de::DeserializeOwned;

const INLINE_LIMIT: usize = 8192;

impl Store {
    pub(super) fn packed(&self, data: String) -> Result<String> {
        if data.len() < INLINE_LIMIT {
            return Ok(data);
        }
        let bytes = data.as_bytes();
        let hash = digest(bytes);
        let inserted = self.db.execute(
            "INSERT INTO attachments(hash,bytes) VALUES(?1,?2) ON CONFLICT(hash) DO NOTHING",
            params![hash, bytes],
        )?;
        if inserted == 0 {
            let matches: bool = self.db.query_row(
                "SELECT bytes=?2 FROM attachments WHERE hash=?1",
                params![hash, bytes],
                |row| row.get(0),
            )?;
            ensure!(matches, "Corrupt object {hash}");
        }
        Ok(format!("#{hash}"))
    }

    // SQLite can read a BLOB length from its header, without loading the
    // input graph again when a worker returns a large result.
    pub(super) fn request_size(&self, id: &str) -> Result<usize> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT CASE WHEN substr(request,1,1)='#'
                THEN (SELECT length(bytes) FROM attachments WHERE hash=substr(request,2))
                ELSE length(CAST(request AS BLOB)) END FROM jobs WHERE id=?1",
            )?
            .query_row([id], |row| row.get::<_, i64>(0))?
            .try_into()?)
    }

    pub(super) fn unpack<T: DeserializeOwned>(&self, data: &str) -> Result<T> {
        let Some(hash) = data.strip_prefix('#') else {
            return Ok(serde_json::from_str(data)?);
        };
        ensure!(
            hash.len() == 64 && hash.bytes().all(|x| x.is_ascii_hexdigit()),
            "Invalid object key"
        );
        let mut query = self
            .db
            .prepare_cached("SELECT bytes FROM attachments WHERE hash=?1")?;
        let mut rows = query.query([hash])?;
        let row = rows
            .next()?
            .with_context(|| format!("Missing object {hash}"))?;
        let bytes = row.get_ref(0)?.as_blob()?;
        ensure!(digest(bytes) == hash, "Corrupt object {hash}");
        Ok(serde_json::from_slice(bytes)?)
    }
}
