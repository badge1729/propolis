//! Lightweight source discovery only. These names and signatures are
//! navigation hints from text, never declarations accepted by Lean.
use super::{Results, Term, passage, short};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use walkdir::{DirEntry, WalkDir};

// WalkDir's link policy starts inside each root. Also check the explicit
// project and every component of the otherwise hidden Lake dependency.
fn directory(path: &Path) -> bool {
    let Ok(metadata) = path.symlink_metadata() else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    metadata.is_dir()
}
fn mathlib_root(project: &Path) -> Option<PathBuf> {
    let mut path = project.to_owned();
    for part in [".lake", "packages", "mathlib", "Mathlib"] {
        path.push(part);
        if !directory(&path) {
            return None;
        }
    }
    Some(path)
}

fn visible(entry: &DirEntry) -> bool {
    if entry.depth() == 0 {
        return true;
    }
    let name = entry.file_name().to_string_lossy();
    if name.starts_with('.')
        || entry.file_type().is_symlink()
        || ["build", "target", "node_modules", "dist"]
            .iter()
            .any(|dir| name.eq_ignore_ascii_case(dir))
    {
        return false;
    }
    // Junctions are reparse points but are not necessarily symlinks on Windows.
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const HIDDEN: u32 = 0x2;
        const REPARSE_POINT: u32 = 0x400;
        if !entry
            .path()
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_attributes() & (HIDDEN | REPARSE_POINT) == 0)
        {
            return false;
        }
    }
    true
}

// Mask strings and comments (including nested Lean block comments) without
// moving offsets in the UTF-8 source. A mention in a docstring can still be
// found by text search, but should not outrank a real declaration.
fn code(source: &str) -> String {
    let mut bytes = source.as_bytes().to_owned();
    let mut depth = 0;
    let mut string = false;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        let next = bytes.get(i + 1).copied();
        if c == b'\n' {
            i += 1;
            continue;
        }
        let mut width = 1;
        if string {
            if c == b'\\' && next.is_some_and(|b| b != b'\n') {
                width = 2;
            } else if c == b'"' {
                string = false;
            }
        } else if c == b'/' && next == Some(b'-') {
            depth += 1;
            width = 2;
        } else if depth > 0 {
            if c == b'-' && next == Some(b'/') {
                depth -= 1;
                width = 2;
            }
        } else if c == b'-' && next == Some(b'-') {
            width = bytes[i..]
                .iter()
                .position(|b| *b == b'\n')
                .unwrap_or(bytes.len() - i);
        } else if c == b'"' {
            string = true;
        } else {
            i += 1;
            continue;
        }
        bytes[i..i + width].fill(b' ');
        i += width;
    }
    String::from_utf8(bytes).expect("masked complete UTF-8 sequences")
}

static HEAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?m)^[ \t]*(?:@\[[^\]\n]*\][ \t]*)*",
        r"(?:(?:private|protected|noncomputable|unsafe|partial|local|scoped|public)[ \t]+)*",
        r"(namespace|section|end|theorem|lemma|def|abbrev|opaque|structure|class|inductive|axiom|instance)\b",
        r"(?:[ \t]+(«[^»\n]+»|[^\s:({\[]+))?",
    )).unwrap()
});

fn file_hit(path: &str, line: usize, snippet: &str) -> Value {
    let library = path.strip_prefix(".lake/packages/mathlib/");
    let module = library
        .unwrap_or(path)
        .trim_end_matches(".lean")
        .replace('/', ".");
    json!({
        "scope":if library.is_some() { "mathlib" } else { "project" }, "module":module,
        "kind":"file", "id":path, "path":path, "title":path, "line":line,
        "snippet":short(snippet, 240),"status":"source","leadOnly":true
    })
}

// Source text, not an elaborated Lean type. Preserve the original spelling
// and all explicit binders, including binder defaults of the form (x := ...).
const HEADER_LIMIT: usize = 2048;
fn signature<'a>(source: &'a str, code: &str) -> (&'a str, bool) {
    let end = source.floor_char_boundary(source.len().min(HEADER_LIMIT));
    let head = &code[..end];
    let mut depth = 0usize;
    for (at, c) in head.char_indices() {
        match c {
            '(' | '{' | '[' | '⦃' => depth += 1,
            ')' | '}' | ']' | '⦄' => depth = depth.saturating_sub(1),
            ':' if depth == 0 && head[at..].starts_with(":=") => {
                return (source[..at].trim(), false);
            }
            'w' if depth == 0
                && head[at..].starts_with("where")
                && head[..at].ends_with(char::is_whitespace)
                && head[at + 5..]
                    .chars()
                    .next()
                    .is_none_or(char::is_whitespace) =>
            {
                return (source[..at].trim(), false);
            }
            '\n' if depth == 0 && !head[at + 1..].starts_with([' ', '\t']) => {
                return (source[..at].trim(), false);
            }
            _ => {}
        }
    }
    (source[..end].trim(), end < source.len())
}

fn add_signature(hit: &mut Value, signature: &str, truncated: bool) {
    hit["snippet"] = json!(short(signature, 240));
    if truncated {
        hit["signatureTruncated"] = json!(true);
    } else {
        hit["signature"] = json!(signature);
    }
}

pub(super) fn record_signature(hit: &mut Value, source: &str, line: u64) {
    let src = if line > 1 {
        let Some((index, _)) = source.match_indices('\n').nth((line - 2) as usize) else {
            return;
        };
        &source[index + 1..]
    } else {
        source
    };
    let masked = code(&src[..src.floor_char_boundary(src.len().min(HEADER_LIMIT))]);
    if HEAD.find(&masked).is_some_and(|m| m.start() == 0) {
        let (header, clipped) = signature(src, &masked);
        add_signature(hit, header, clipped);
    } else if let Some(line) = src.lines().next() {
        hit["snippet"] = json!(short(line, 240));
    }
}

fn declarations(
    path: &str,
    source: &str,
    term: &Term,
    hits: &mut Results,
    seen: &mut HashSet<String>,
) -> bool {
    let mut matched = false;
    let code = code(source);
    let mut scopes = vec![];
    let mut prefix = String::new();
    let mut last = 0;
    let mut line = 1;
    for captures in HEAD.captures_iter(&code) {
        let name = captures.get(2).map_or("", |m| m.as_str());
        let kind = &captures[1];
        match kind {
            "namespace" => {
                scopes.push(prefix.len());
                prefix.push_str(name);
                prefix.push('.');
                continue;
            }
            "section" => {
                scopes.push(prefix.len());
                continue;
            }
            "end" => {
                prefix.truncate(scopes.pop().unwrap_or(0));
                continue;
            }
            _ if name.is_empty() || prefix.len() + name.len() > 2048 => continue,
            _ => {}
        }
        let start = captures.get(0).unwrap().start();
        line += code[last..start].bytes().filter(|c| *c == b'\n').count();
        last = start;
        let full = match name.strip_prefix("_root_.") {
            Some(name) => name.to_owned(),
            None => format!("{prefix}{name}"),
        };
        let (header, clipped) = signature(&source[start..], &code[start..]);
        let score = if let Some(score) = term.symbol_score(&full) {
            // Prefer compiler-reported symbols to equally good lexical matches.
            score - 5
        } else if let Some((rank, _)) = term.passage(header) {
            36 + 3 * rank
        } else {
            continue;
        };
        matched = true;
        if !clipped && !seen.insert(crate::digest(format!("{full}\0{header}"))) {
            continue;
        }
        hits.push(score, || {
            let mut hit = file_hit(path, line, header);
            add_signature(&mut hit, header, clipped);
            hit["name"] = json!(full);
            hit["declaration"] = json!(kind);
            hit
        });
    }
    matched
}

pub(super) fn search(
    project: &Path,
    local: bool,
    mathlib: bool,
    term: &Term,
    hits: &mut Results,
    reply: &mut Value,
    cancelled: &dyn Fn() -> bool,
) {
    // A local project and Mathlib share one I/O and declaration budget.
    const MAX_ENTRIES: usize = 50_000;
    const MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
    const MAX_BYTES: u64 = 16 * 1024 * 1024;
    if !directory(project) {
        if mathlib {
            reply["mathlibAvailable"] = json!(false);
        }
        reply["skippedPaths"] = json!(1);
        return;
    }
    let package = if mathlib { mathlib_root(project) } else { None };
    if mathlib {
        reply["mathlibAvailable"] = json!(package.is_some());
    }
    let roots = local
        .then_some(project)
        .into_iter()
        .chain(package.as_deref());
    let files = roots.flat_map(|root| {
        WalkDir::new(root)
            .follow_links(false)
            .follow_root_links(false)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(visible)
    });
    let mut seen = HashSet::new();
    let mut remaining = MAX_TOTAL_BYTES;
    let mut skipped = 0;
    for (index, entry) in files.enumerate() {
        if cancelled() {
            return;
        }
        if index >= MAX_ENTRIES || seen.len() >= 250_000 {
            reply["truncated"] = json!(true);
            break;
        }
        let Ok(entry) = entry else {
            skipped += 1;
            continue;
        };
        let path = entry.path();
        if !entry.file_type().is_file() || path.extension().is_none_or(|e| e != "lean") {
            continue;
        }
        let Ok(relative) = path.strip_prefix(project) else {
            continue;
        };
        let id = relative
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/");
        if !entry.metadata().is_ok_and(|m| m.len() <= MAX_BYTES) {
            skipped += 1;
            continue;
        }
        // A file can grow between directory enumeration and this read. Never
        // index a partial file or depend solely on a previous length check.
        let mut bytes = Vec::new();
        let read = File::open(path).and_then(|file| {
            file.take(MAX_BYTES.min(remaining) + 1)
                .read_to_end(&mut bytes)
        });
        let Some(left) = remaining.checked_sub(bytes.len() as u64) else {
            reply["truncated"] = json!(true);
            break;
        };
        remaining = left;
        let Ok(source) = String::from_utf8(bytes) else {
            skipped += 1;
            continue;
        };
        if read.is_err() || source.len() as u64 > MAX_BYTES {
            skipped += 1;
            continue;
        }
        if term.query.is_empty() {
            hits.push(1, || file_hit(&id, 1, &source));
            continue;
        }
        let found = term.passage(&source);
        if found.is_some() && declarations(&id, &source, term, hits, &mut seen) {
            continue;
        }
        // Mathlib is an opt-in declaration lookup. Suppress incidental references
        // in other modules, imports and comments.
        if id.starts_with(".lake/packages/mathlib/") {
            continue;
        }
        // Only use a file-level mention when no declaration matched. Terms
        // scattered over unrelated proofs are weak evidence of relevance.
        if let Some((rank, at)) = found {
            let (snippet, line) = passage(&source, at);
            if rank > 1 || term.passage(&snippet).is_some() {
                hits.push(22 + rank * 3, || file_hit(&id, line, &snippet));
                continue;
            }
        }
        if term.exact.is_match(&id) {
            hits.push(19, || file_hit(&id, 1, &source));
        }
    }
    if skipped > 0 {
        reply["skippedPaths"] = json!(skipped);
    }
}
