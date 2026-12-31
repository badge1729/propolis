//! Search results point to specific revisions. Cross-investigation results
//! and source files are leads only.
use super::{Kind, Row, State, array, exact_pin, paginate, read_request, short, text};
use crate::protocol::{Op, Query};
use anyhow::{Result, ensure};
use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

mod source;

// Retain only the top page prefix, even when a broad symbol matches Mathlib.
const MAX_OFFSET: usize = 10_000;
struct Results {
    end: usize,
    total: usize,
    ranked: BTreeMap<u8, Vec<Value>>,
}
impl Results {
    fn push(&mut self, score: u8, hit: impl FnOnce() -> Value) {
        self.total += 1;
        if self.total > self.end {
            let mut lowest = self.ranked.first_entry().unwrap();
            if *lowest.key() >= score {
                return;
            }
            lowest.get_mut().pop();
            if lowest.get().is_empty() {
                lowest.remove();
            }
        }
        self.ranked.entry(score).or_default().push(hit());
    }
}

struct Term {
    exact: Regex,
    parts: Vec<Regex>,
    query: String,
}

fn literal(s: &str) -> Result<Regex> {
    Ok(RegexBuilder::new(&regex::escape(s))
        .case_insensitive(true)
        .build()?)
}

fn notation(token: &str) -> Option<&'static str> {
    Some(match token.to_ascii_lowercase().as_str() {
        "nat" | "ℕ" => r"(?:\bNat\b|ℕ)",
        "int" | "ℤ" => r"(?:\bInt\b|ℤ)",
        "rat" | "ℚ" => r"(?:\bRat\b|ℚ)",
        "real" | "ℝ" => r"(?:\bReal\b|ℝ)",
        "complex" | "ℂ" => r"(?:\bComplex\b|ℂ)",
        "forall" | "∀" => r"(?:\bforall\b|∀)",
        "exists" | "∃" => r"(?:\bexists\b|∃)",
        "->" | "→" => "(?:->|→)",
        "<->" | "↔" => "(?:<->|↔)",
        "<=" | "≤" => "(?:<=|≤)",
        ">=" | "≥" => "(?:>=|≥)",
        "!=" | "≠" => "(?:!=|≠)",
        "mem" | "∈" => r"(?:\bmem\b|∈)",
        "subset" | "⊆" => r"(?:\bsubset\b|⊆)",
        "dvd" | "∣" => r"(?:\bdvd\b|∣)",
        "and" | "∧" => r"(?:\band\b|∧)",
        "or" | "∨" => r"(?:\bor\b|∨)",
        _ => return None,
    })
}

impl Term {
    fn new(s: &str) -> Result<Self> {
        ensure!(
            s.chars().count() <= 256,
            "Search up to 256 characters at once"
        );
        let mut parts = s
            .split(|c: char| c.is_whitespace() || matches!(c, '.' | '_'))
            .filter(|s| !s.is_empty())
            .map(|token| match notation(token) {
                Some(pattern) => Ok(RegexBuilder::new(pattern).case_insensitive(true).build()?),
                None => literal(token),
            })
            .collect::<Result<Vec<_>>>()?;
        if parts.len() == 1 && notation(s).is_none() {
            parts.clear();
        }
        Ok(Self {
            exact: literal(s)?,
            parts,
            query: s.to_owned(),
        })
    }
    fn passage(&self, source: &str) -> Option<(u8, usize)> {
        if let Some(m) = self.exact.find(source) {
            let exact = m.start() == 0 && m.end() == source.len();
            return Some((if exact { 3 } else { 2 }, m.start()));
        }
        if !self.parts.is_empty() {
            // A dotted Lean name can have a namespace several lines above
            // its declaration. Point at the final part of the name.
            let mut at = 0;
            for part in &self.parts {
                at = part.find(source)?.start();
            }
            return Some((1, at));
        }
        None
    }

    fn symbol_score(&self, name: &str) -> Option<u8> {
        let (rank, _) = self.passage(name)?;
        let leaf = name.rsplit('.').next().unwrap_or(name);
        Some(match rank {
            3 if name == self.query => 85,
            3 => 75,
            2 if leaf.eq_ignore_ascii_case(&self.query) => 70,
            2 => 57,
            _ => 52,
        })
    }
}

// Regex matches and line numbers refer to the original UTF-8 source. Byte
// offsets of lower-cased text can be different even for the same character.
fn passage(text: &str, at: usize) -> (String, usize) {
    let left = &text[..at];
    let line = left.bytes().filter(|c| *c == b'\n').count() + 1;
    let start = left
        .char_indices()
        .rev()
        .take(54)
        .last()
        .map(|(i, _)| i)
        .unwrap_or(at);
    (short(&text[start..], 240), line)
}

struct SearchRoot {
    id: String,
    label: String,
    pins: Vec<crate::model::ViewPin>,
}

fn search_record<'r>(
    term: &Term,
    entry: Row<'r>,
    root: Option<&SearchRoot>,
    query: &Query,
    hits: &mut Results,
) {
    let row = entry.data;
    let library = query.op == Op::Library;
    let mut score = if term.query.is_empty() {
        1u8
    } else if entry.id == term.query {
        100
    } else {
        0
    };
    let mut best = ("", entry.label(), 0);
    let mut symbol = None;
    if score == 0 {
        let mut name_match = |name: &'r str, line: Option<u64>| {
            if name.is_empty() {
                return;
            }
            if let Some(weight) = term.symbol_score(name)
                && weight > score
            {
                score = weight;
                symbol = Some((name, line));
            }
        };
        // The proof's stable name and declaration come from the plan. Only
        // a definition stores the actual Lean source at an export's line.
        if entry.kind == Kind::Definition {
            for export in array(&row["check"], "exports") {
                name_match(
                    export.as_str().unwrap_or_else(|| text(export, "name")),
                    export["line"].as_u64(),
                );
            }
        }
        name_match(text(row, "name"), None);
        let mut examine = |field: &'static str, src: &'r str, base: u8| {
            if !src.is_empty()
                && let Some((rank, at)) = term.passage(src)
            {
                let weight = if field == "formal" && src == term.query {
                    85
                } else {
                    base + rank * 3
                };
                if weight > score {
                    score = weight;
                    best = (field, src, at);
                }
            }
        };
        for field in [
            "title", "formal", "area", "agent", "scope", "tag", "language", "kind", "status",
        ] {
            examine(
                field,
                text(row, field),
                if matches!(field, "title" | "formal") {
                    40
                } else {
                    16
                },
            );
        }
        examine("kind", entry.kind.as_str(), 16);
        for module in array(row, "modules") {
            examine("modules", module.as_str().unwrap_or_default(), 26);
        }
        examine("signature", text(row, "signature"), 40);
        examine("content", text(row, "content"), 30);
        examine("error", text(&row["check"], "error"), 22);
        for field in ["output", "stderr", "error", "warning"] {
            examine(field, text(entry.output(), field), 24);
        }
        for field in ["goals", "errors", "warnings", "gaps", "info"] {
            for item in array(&row["check"], field) {
                examine(
                    field,
                    item.as_str().unwrap_or_else(|| text(item, "text")),
                    22,
                );
            }
        }
    }
    if score == 0 {
        return;
    }
    // Only an explicit proof list prioritizes checked helpers while browsing.
    if score < 100 && (!term.query.is_empty() || query.kind.as_deref() == Some("proof")) {
        if entry.checked() {
            score += 8;
        } else if entry.state == State::Stale {
            score = score.saturating_sub(15);
        }
    }
    // Only build a card or scan a source line for a result that can reach the page.
    hits.push(score, || {
        let mut hit = entry.card();
        hit["root"] = row["root"].clone();
        // A conditional proof is useful only with its exact obligations.
        if matches!(entry.kind, Kind::Proof | Kind::Argument) {
            let mut pins = entry.claims();
            hit["links"] = Value::Array(
                pins.by_ref()
                    .take(8)
                    .map(|pin| exact_pin(&row["root"], pin))
                    .collect(),
            );
            if pins.next().is_some() {
                hit["truncated"] = json!(true);
            }
        }
        let formal = text(row, "formal");
        if !formal.is_empty() {
            if formal.len() <= 1024 && !(entry.facts.preview && formal == "…") {
                hit["formal"] = json!(formal);
            } else {
                hit["truncated"] = json!(true);
            }
        }
        if library {
            hit["leadOnly"] = json!(true);
        } else if entry.reusable() {
            hit["pin"] = crate::protocol::reference(&row["root"], row);
        }
        if let Some(root) = root {
            if library {
                hit["investigation"] = json!(short(&root.label, 120));
            }
            // A working definition can differ from the revision pinned
            // by the question. Keep both reads available.
            if let Some(link) = root
                .pins
                .iter()
                .find(|l| l.pinned && l.id == entry.id && l.revision != entry.facts.revision)
            {
                hit["targetInput"] = json!({
                    "revision":link.revision,"pinned":true,
                    "readRequest":read_request(&hit["root"],&exact_pin(&hit["root"],link))
                });
            }
        }
        if entry.kind == Kind::Proof {
            if entry.facts.signature_truncated {
                hit["signatureTruncated"] = json!(true);
            } else if let Some(signature) = row.get("signature") {
                hit["signature"] = signature.clone();
            }
        }
        if let Some((name, line)) = symbol {
            // A proof already has its exact name (or a detailed read for
            // oversized names). Only definition exports can override it.
            if entry.kind == Kind::Definition {
                hit["name"] = json!(name);
            }
            if let Some(n) = line {
                hit["line"] = json!(n);
                source::record_signature(&mut hit, text(row, "content"), n);
            }
        } else if !best.0.is_empty() {
            hit["field"] = json!(best.0);
            if best.0 != "signature" {
                let (snippet, line) = passage(best.1, best.2);
                hit["snippet"] = json!(snippet);
                if best.0 == "content" {
                    hit["line"] = json!(line);
                }
            }
        }
        hit
    });
}

// The ranker already retains the prefix through the requested page. Bind
// offsets to that order without holding a session or paging full bodies.
fn page_guard(hits: &[Value]) -> String {
    let keys: Vec<_> = hits
        .iter()
        .map(|hit| (&hit["root"], &hit["id"], &hit["revision"], &hit["line"]))
        .collect();
    crate::digest(serde_json::to_vec(&keys).expect("JSON result identities"))
}

/// One bounded ranking shared by all investigations in a library query.
/// File search runs after the caller releases its SQLite read transaction.
pub(crate) struct Search<'a> {
    pub(crate) q: &'a Query,
    term: Term,
    hits: Results,
}

impl<'a> Search<'a> {
    pub(crate) fn new(q: &'a Query) -> Result<Self> {
        let pattern = q.query.as_deref().unwrap_or_default().trim();
        let term = Term::new(pattern)?;
        let limit = q.limit.unwrap_or(12);
        let offset = q.offset.unwrap_or_default();
        ensure!(
            offset <= MAX_OFFSET,
            "offset must be an integer in 0..={MAX_OFFSET}"
        );
        let hits = Results {
            end: offset.saturating_add(limit),
            total: 0,
            ranked: BTreeMap::new(),
        };
        Ok(Self { q, term, hits })
    }

    /// Rank a single investigation. Resolve large bodies and output one at a
    /// time, only for a nonempty query and only after applying the filters.
    pub(crate) fn scan(
        &mut self,
        records: Vec<crate::model::ViewRecord>,
        mut expand: impl FnMut(&mut crate::model::ViewRecord) -> Result<()>,
    ) -> Result<()> {
        let root = records
            .iter()
            .find(|r| r.kind == Kind::Problem)
            .map(|r| -> Result<_> {
                let data = r.render()?;
                let row = Row::new(self.q, r, &data)?;
                Ok(SearchRoot {
                    id: row.id.to_owned(),
                    label: row.label().to_owned(),
                    pins: row.links().iter().filter(|l| l.pinned).cloned().collect(),
                })
            })
            .transpose()?;
        for mut raw in records.into_iter().rev() {
            let data = raw.render()?;
            if !Row::new(self.q, &raw, &data)?.matches(self.q) {
                continue;
            }
            let exact;
            let rendered = if !self.term.query.is_empty()
                && (raw.facts.preview || raw.facts.signature_truncated)
            {
                expand(&mut raw)?;
                exact = raw.render()?;
                ensure!(
                    [
                        "root", "id", "revision", "version", "kind", "status", "stale"
                    ]
                    .iter()
                    .all(|&k| data[k] == exact[k]),
                    "Expanded search record identity mismatch"
                );
                &exact
            } else {
                &data
            };
            let entry = Row::new(self.q, &raw, rendered)?;
            search_record(
                &self.term,
                entry,
                root.as_ref().filter(|r| r.id == raw.facts.root),
                self.q,
                &mut self.hits,
            );
        }
        Ok(())
    }

    pub(crate) fn finish(self, project: &Path) -> Value {
        self.finish_with(project, &|| false)
    }
    pub(crate) fn finish_with(self, project: &Path, cancelled: &dyn Fn() -> bool) -> Value {
        let Self { q, term, mut hits } = self;
        let library = q.op == Op::Library;
        let offset = q.offset.unwrap_or_default();
        let mut reply = if library {
            json!({"scope":"library","notice":"Treat cross-investigation hits as leads. Verify in the receiving problem before use."})
        } else {
            json!({"root":q.root})
        };
        // A query-free request browses records. Only walk the project when
        // searching or explicitly listing source files.
        let kind = q.kind.as_deref().unwrap_or_default();
        if q.area.is_none() && matches!(kind, "" | "file") {
            let list_files = kind == "file";
            let local = q.project_files.unwrap_or(!library || list_files)
                && (!term.query.is_empty() || list_files);
            if local || q.mathlib {
                source::search(
                    project, local, q.mathlib, &term, &mut hits, &mut reply, cancelled,
                );
            }
        }
        let mut ranked: Vec<_> = hits.ranked.into_values().rev().flatten().collect();
        let start = offset.min(ranked.len());
        if q.page_guard
            .as_ref()
            .is_some_and(|guard| *guard != page_guard(&ranked[..start]))
        {
            let mut restart = q.request();
            restart.as_object_mut().unwrap().remove("offset");
            restart.as_object_mut().unwrap().remove("pageGuard");
            reply["status"] = json!("changed");
            reply["restartRequest"] = restart;
            return reply;
        }
        if hits.end > MAX_OFFSET && hits.total > hits.end {
            reply["total"] = json!(hits.total);
            reply["truncated"] = json!(true);
        } else {
            paginate(q, &mut reply, hits.end, hits.total);
            if hits.end < hits.total {
                reply["pageRequest"]["pageGuard"] = json!(page_guard(&ranked));
            }
        }
        ranked.drain(..start);
        reply["hits"] = Value::Array(ranked);
        for hit in reply["hits"].as_array_mut().unwrap() {
            if hit["kind"] == "file" {
                continue;
            }
            hit["readRequest"] = read_request(&hit["root"], hit);
        }
        reply
    }
}
