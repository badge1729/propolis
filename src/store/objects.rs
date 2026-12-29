//! New objects participate in the same SQLite transaction as their references.
//! Older projects can still contain immutable files under .propolis/objects.
use super::{Store, digest};
use anyhow::{Context, Result, ensure};
use rusqlite::{OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use std::fs;

const INLINE_LIMIT: usize = 8192;

impl Store {
    pub(super) fn packed(&self, value: &impl Serialize) -> Result<String> {
        let data = serde_json::to_string(value)?;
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
        let bytes: Vec<u8> = match query.query_row([hash], |row| row.get(0)).optional()? {
            Some(bytes) => bytes,
            None => {
                let path = self
                    .legacy_objects
                    .as_ref()
                    .with_context(|| format!("Missing object {hash}"))?
                    .join(hash);
                fs::read(path).with_context(|| format!("Missing object {hash}"))?
            }
        };
        ensure!(digest(&bytes) == hash, "Corrupt object {hash}");
        Ok(serde_json::from_slice(&bytes)?)
    }
}
