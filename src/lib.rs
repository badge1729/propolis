//! A local service for shared mathematical investigations.
//!
//! Open a [`Workspace`] and send JSON requests to [`Workspace::handle`].
//! [`guide`] gives a worked example. [`schema`] describes the MCP entry
//! point. Request `{"op":"schema","for":"edit"}` for a single operation.
//!
//! ```
//! use propolis::Workspace;
//! use serde_json::json;
//!
//! # fn main() -> anyhow::Result<()> {
//! let project = tempfile::tempdir()?;
//! let workspace = Workspace::open(project.path(), true)?;
//! let note = workspace.handle(json!({
//!     "op":"write", "agent":"lead", "area":"Induction",
//!     "role":"approach", "title":"Reduce to the next case", "content":"Try induction."
//! }))?;
//! let saved = workspace.handle(json!({"op":"read", "root":note["root"], "id":note["id"]}))?;
//! assert_eq!(saved["content"], "Try induction.");
//! assert_eq!(saved["revision"], 1);
//! # Ok(())
//! # }
//! ```
//!
//! IDs are local to an investigation. Share its `root` with collaborators
//! and supply the current `revision` when editing. Large reads return a
//! `pageRequest` for the next slice of a field or a `detailRequest` for
//! the complete record. [`Record`] represents the internal storage format.
//!
//! Use trusted projects. Memory mode discards database state, but programs
//! and Lean still execute with the local account's privileges.
#![recursion_limit = "256"]
pub mod desktop;
pub mod experiment;
mod jobs;
pub mod lean;
mod legacy;
mod model;
mod plan;
mod protocol;
mod reading;
mod store;
pub mod transport;
mod views;
mod workspace;

pub use jobs::Workspace;
pub use model::{Link, Record};
pub use protocol::{demo, guide, schema};

/// Content addresses and execution receipts use the same lowercase SHA-256 encoding.
fn digest(bytes: impl AsRef<[u8]>) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(bytes))
}

fn now() -> String {
    // Fixed precision keeps timestamps sortable alongside existing records.
    format!("{:.3}", jiff::Timestamp::now())
}

#[test]
fn timestamps_keep_the_stored_millisecond_utc_format() {
    let stamp = now();
    assert_eq!(stamp.len(), 24);
    assert!(stamp.ends_with('Z'));
    assert_eq!(&stamp[19..20], ".");
    assert!(stamp.parse::<jiff::Timestamp>().is_ok());
}
