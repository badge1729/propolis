//! Publish each content-addressed object before SQLite can reference it.
//! A failed transaction may orphan a file, but cannot replace a prior one.
use super::{Store, digest};
use anyhow::{Context, Result, ensure};
use rusqlite::params;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{fs, io::Write};
use tempfile::NamedTempFile;

const INLINE_LIMIT: usize = 8192;

impl Store {
    pub(super) fn packed(&self, value: &Value) -> Result<String> {
        let data = serde_json::to_string(value)?;
        if data.len() < INLINE_LIMIT {
            return Ok(data);
        }
        let bytes = data.as_bytes();
        let hash = digest(bytes);
        if let Some(dir) = &self.blobs {
            let path = dir.join(&hash);
            if path.try_exists()? {
                // A damaged object may still have the correct filename.
                ensure!(fs::read(path)? == bytes, "Corrupt object {hash}");
            } else {
                let mut f = NamedTempFile::new_in(dir)?;
                f.write_all(bytes)?;
                f.as_file().sync_all()?;
                f.persist_noclobber(path)?;
                #[cfg(unix)]
                fs::File::open(dir)?.sync_all()?;
            }
        } else {
            self.db.execute(
                "INSERT OR IGNORE INTO attachments(hash,bytes) VALUES(?1,?2)",
                params![hash, bytes],
            )?;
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
        let bytes: Vec<u8> = if let Some(dir) = &self.blobs {
            fs::read(dir.join(hash)).with_context(|| format!("Missing object {hash}"))?
        } else {
            self.db
                .query_row(
                    "SELECT bytes FROM attachments WHERE hash=?1",
                    [hash],
                    |row| row.get(0),
                )
                .with_context(|| format!("Missing object {hash}"))?
        };
        ensure!(digest(&bytes) == hash, "Corrupt object {hash}");
        Ok(serde_json::from_slice(&bytes)?)
    }
}
