//! A local service for shared mathematical investigations.
//!
//! Open a [`Workspace`] and send JSON requests to [`Workspace::handle`].
//! [`guide`] gives a worked example. [`schema`] describes the MCP entry
//! point. Request `{"op":"schema","for":"write"}` for a single operation.
//!
//! ```
//! use propolis::Workspace;
//! use serde_json::json;
//!
//! # fn main() -> anyhow::Result<()> {
//! let project = tempfile::tempdir()?;
//! let workspace = Workspace::open(project.path(), true)?;
//! workspace.handle(json!({"op":"open","objective":"Induction"}))?;
//! let note = workspace.handle(json!({
//!     "op":"write", "agent":"lead", "area":"Induction",
//!     "title":"Reduce to the next case", "content":"Try induction."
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
mod compat;
pub mod desktop;
mod evidence;
pub mod experiment;
pub mod lean;
mod model;
mod plan;
pub mod portable;
mod process;
mod protocol;
mod publication;
mod reading;
mod store;
pub mod transport;
mod views;
mod workspace;

pub use model::{Body, Kind, Link, Record, Statement};
pub use protocol::{demo, guide, schema};
pub use workspace::Workspace;

/// Shared instruction for agents entering an investigation.
pub const WORKSPACE_HINT: &str = "Work entirely in Propolis. Share one project and root with collaborators. Choose your methods. Save useful results. Scratch notes are optional.";

/// Optional presentation guidance for agents starting an investigation.
pub const WRITING_HINT: &str = "Use descriptive titles, Markdown, `$x$` and `$$x$$`. Revise existing documents and reuse work areas. Nest with `Area / Subarea`.";

/// The command line, JSON Lines and MCP return the same actionable error chain.
pub fn diagnostic(error: anyhow::Error) -> serde_json::Value {
    serde_json::json!({"status":"error","error":format!("{error:#}")})
}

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
