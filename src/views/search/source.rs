//! Lightweight source discovery only. These names and signatures are
//! navigation hints from text, never declarations accepted by Lean.
use super::{Results, Term, passage, short};
use regex::Regex;
use serde_json::{Value, json};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;
use walkdir::{DirEntry, WalkDir};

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
    json!({
        "kind":"file", "id":path, "path":path, "title":path, "line":line,
        "snippet":short(snippet, 240),"status":"source","leadOnly":true
    })
}

fn declarations(path: &str, source: &str, term: &Term, hits: &mut Results) {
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
        let head = &code[start..];
        let end = head.char_indices().nth(512).map_or(head.len(), |(i, _)| i);
        let header = &head[..end];
        let signature = header
            .split(":=")
            .next()
            .unwrap()
            .lines()
            .take(8)
            .enumerate()
            .take_while(|(i, l)| *i == 0 || l.starts_with(char::is_whitespace))
            .map(|(_, l)| l.trim())
            .collect::<Vec<_>>()
            .join(" ");
        let score = if let Some(score) = term.symbol_score(&full) {
            // Prefer compiler-reported symbols to equally good lexical matches.
            score - 5
        } else if let Some((rank, _)) = term.passage(&signature) {
            36 + 3 * rank
        } else {
            continue;
        };
        hits.push(score, || {
            let mut hit = file_hit(path, line, &signature);
            hit["name"] = json!(full);
            hit["declaration"] = json!(kind);
            hit
        });
    }
}

pub(super) fn project_hits(project: &Path, term: &Term, hits: &mut Results) -> usize {
    const MAX_BYTES: u64 = 16 * 1024 * 1024;
    let files = WalkDir::new(project)
        .follow_links(false)
        .follow_root_links(false)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(visible);
    let mut skipped = 0;
    for entry in files {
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
        let mut source = String::new();
        let read =
            File::open(path).and_then(|file| file.take(MAX_BYTES + 1).read_to_string(&mut source));
        if read.is_err() || source.len() as u64 > MAX_BYTES {
            skipped += 1;
            continue;
        }
        if term.query.is_empty() {
            hits.push(1, || file_hit(&id, 1, &source));
            continue;
        }
        let found = term.passage(&source);
        if found.is_some() {
            let before = hits.total;
            declarations(&id, &source, term, hits);
            if hits.total > before {
                continue;
            }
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
    skipped
}
