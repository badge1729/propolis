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
mod local;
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
#[doc(hidden)]
pub use process::run_update;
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

// Execution and client deadlines share these budgets.
const JOB_WAIT_MS: u64 = 30_000;
const PACKAGE_MS: u64 = 600_000;

// An explicit Lean budget must fit inside both the service and client waits.
// Keep the normal hour for queueing and cold starts.
fn certification_wait_ms(timeout_ms: Option<u64>) -> u64 {
    3_600_000 + timeout_ms.unwrap_or(0).min(lean::MAX_TIME)
}

/// Content addresses and execution receipts use the same lowercase SHA-256 encoding.
fn digest(bytes: impl AsRef<[u8]>) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(bytes))
}

// Hash the same compact encoding as to_vec, without retaining a second
// copy of a large submission, input graph or search page.
fn json_digest(value: &(impl serde::Serialize + ?Sized)) -> serde_json::Result<String> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    serde_json::to_writer(std::io::BufWriter::new(&mut hash), value)?;
    Ok(hex::encode(hash.finalize()))
}

fn file_digest(path: &std::path::Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    std::io::copy(&mut std::fs::File::open(path)?, &mut hash)?;
    Ok(hex::encode(hash.finalize()))
}

// Publish a staged tree in one operation, without replacing even an empty
// directory claimed by another process. std::fs::rename allows replacement.
fn publish_directory(source: &std::path::Path, dest: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::{io, os::windows::ffi::OsStrExt, path::Path};
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
        let wide = |path: &Path| {
            path.as_os_str()
                .encode_wide()
                .chain([0])
                .collect::<Vec<_>>()
        };
        let from = wide(&local::native_target(source)?);
        let to = wide(&local::native_target(dest)?);
        if [&from, &to].iter().any(|s| s[..s.len() - 1].contains(&0)) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // SAFETY: Both terminated UTF-16 buffers live through this synchronous
        // call. Zero flags prohibit replacement and cross-volume copying.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        Ok(renameat_with(
            CWD,
            source,
            CWD,
            dest,
            RenameFlags::NOREPLACE,
        )?)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = (source, dest);
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

/// Bound both the initial allocation and the read if a file grows while open.
fn read_bounded(path: &std::path::Path, limit: u64) -> anyhow::Result<Vec<u8>> {
    use std::io::Read;
    let meta = path.metadata()?;
    anyhow::ensure!(meta.is_file(), "Expected regular file {}", path.display());
    anyhow::ensure!(
        meta.len() <= limit,
        "{} exceeds {limit} bytes",
        path.display()
    );
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= limit,
        "{} exceeds {limit} bytes",
        path.display()
    );
    Ok(bytes)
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
