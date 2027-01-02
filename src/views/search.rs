//! Search results point to specific revisions. Cross-investigation results
//! and source files are leads only.
use super::{Kind, State, array, paginate, read_request, short, text};
use crate::{
    model::{Detail, ViewRecord},
    protocol::{Op, Query, SearchSources},
    reading::page_guard,
};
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
        if let Some(bucket) = self.accept(score) {
            bucket.push(hit());
        }
    }
    fn accept(&mut self, score: u8) -> Option<&mut Vec<Value>> {
        self.total += 1;
        if self.total > self.end {
            let mut lowest = self.ranked.first_entry().unwrap();
            if *lowest.key() >= score {
                return None;
            }
            lowest.get_mut().pop();
            if lowest.get().is_empty() {
                lowest.remove();
            }
        }
        Some(self.ranked.entry(score).or_default())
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
    pins: Vec<crate::model::Link>,
}

fn search_record<'r>(
    term: &Term,
    entry: &'r ViewRecord,
    root: Option<&SearchRoot>,
    query: &Query,
    hits: &mut Results,
) {
    let fields = &entry.record;
    let library = query.op == Op::Library;
    let mut score = if term.query.is_empty() {
        1u8
    } else if fields.id == term.query {
        100
    } else {
        0
    };
    let mut best = ("", "", 0);
    let mut symbol = None;
    if score == 0 {
        let check = entry.facts.check.as_ref().unwrap_or(&Value::Null);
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
        if entry.kind() == Kind::Definition {
            for export in array(check, "exports") {
                name_match(
                    export.as_str().unwrap_or_else(|| text(export, "name")),
                    export["line"].as_u64(),
                );
            }
        }
        if entry.kind() == Kind::Proof {
            score = score.max(term.symbol_score(&entry.name()).unwrap_or(0));
        }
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
        let statement = fields.body.statement();
        examine("title", &fields.title, 40);
        if let Some(s) = statement {
            examine("formal", &s.formal, 40);
        }
        examine("area", &fields.area, 16);
        examine("agent", &fields.agent, 16);
        examine("scope", &fields.scope, 16);
        examine("tag", &fields.tag, 16);
        examine("language", fields.body.language(), 16);
        examine("kind", entry.kind().storage_name(), 16);
        examine("status", entry.facts.state.name(), 16);
        examine("kind", entry.kind().as_str(), 16);
        if let Some(s) = statement {
            for module in &s.modules {
                examine("modules", module, 26);
            }
        }
        examine(
            "signature",
            entry.facts.signature.as_deref().unwrap_or_default(),
            40,
        );
        examine("content", &fields.content, 30);
        examine("error", text(check, "error"), 22);
        if let Some(result) = &entry.facts.result {
            for field in ["output", "stderr", "error", "warning"] {
                let value = if field == "error" {
                    result.error.as_deref()
                } else {
                    result.diagnostics.get(field).and_then(Value::as_str)
                };
                examine(field, value.unwrap_or_default(), 24);
            }
        }
        for field in ["goals", "errors", "warnings", "gaps", "info"] {
            for item in array(check, field) {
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
        } else if entry.facts.state == State::Stale {
            score = score.saturating_sub(15);
        }
    }
    // Only build a card or scan a source line for a result that can reach the page.
    if let Some(bucket) = hits.accept(score) {
        let mut hit = entry.card();
        hit["root"] = fields.root.as_str().into();
        // A conditional proof is useful only with its exact obligations.
        if matches!(entry.kind(), Kind::Proof | Kind::Argument) {
            let mut pins = entry.claims();
            hit["links"] = Value::Array(
                pins.by_ref()
                    .take(8)
                    .map(|pin| json!(fields.scoped(pin)))
                    .collect(),
            );
            if pins.next().is_some() {
                hit["truncated"] = json!(true);
            }
        }
        let formal = fields.formal();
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
            hit["pin"] = entry.pin(&fields.root);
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
                .find(|l| l.id == entry.id() && l.revision != entry.record.revision)
            {
                hit["targetInput"] = json!({
                    "revision":link.revision,"pinned":true,
                    "readRequest":crate::reading::read_pin(&fields.root, &link.id, Some(link.revision), false)
                });
            }
        }
        if entry.kind() == Kind::Proof {
            if entry.facts.signature_truncated {
                hit["signatureTruncated"] = json!(true);
            } else if let Some(signature) = &entry.facts.signature {
                hit["signature"] = signature.as_str().into();
            }
        }
        if let Some((name, line)) = symbol {
            // A proof already has its exact name (or a detailed read for
            // oversized names). Only definition exports can override it.
            if entry.kind() == Kind::Definition {
                hit["name"] = json!(name);
            }
            if let Some(n) = line {
                hit["line"] = json!(n);
                source::record_signature(&mut hit, &fields.content, n);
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
        bucket.push(hit);
    }
}

/// One bounded ranking shared by all investigations in a library query.
/// File search runs after the caller releases its SQLite read transaction.
pub(crate) struct Search<'a> {
    pub(crate) q: &'a Query,
    sources: SearchSources,
    term: Term,
    hits: Results,
}

impl<'a> Search<'a> {
    pub(crate) fn new(q: &'a Query) -> Result<Self> {
        Self::with_sources(q, q.search_sources()?)
    }

    pub(crate) fn with_sources(q: &'a Query, sources: SearchSources) -> Result<Self> {
        let term = Term::new(q.search.term())?;
        let offset = q.offset.unwrap_or_default();
        ensure!(
            offset <= MAX_OFFSET,
            "offset must be an integer in 0..={MAX_OFFSET}"
        );
        let hits = Results {
            end: q.search_end(),
            total: 0,
            ranked: BTreeMap::new(),
        };
        Ok(Self {
            q,
            term,
            hits,
            sources,
        })
    }

    /// Rank a single investigation. Resolve large bodies and output one at a
    /// time, only for a nonempty query and only after applying the filters.
    pub(crate) fn scan(
        &mut self,
        records: Vec<ViewRecord>,
        browse_total: Option<usize>,
        mut expand: impl FnMut(&ViewRecord) -> Result<Option<Detail>>,
    ) -> Result<()> {
        let before = self.hits.total;
        let root = records
            .iter()
            .find(|r| r.kind() == Kind::Problem)
            .map(|row| -> Result<_> {
                row.validate(self.q)?;
                Ok(SearchRoot {
                    id: row.id().to_owned(),
                    label: row.label().to_owned(),
                    pins: row
                        .links()
                        .iter()
                        .filter(|l| row.record.frozen_input(l))
                        .cloned()
                        .collect(),
                })
            })
            .transpose()?;
        for mut raw in records.into_iter().rev() {
            // A browse prefix is already ordered and every match has the
            // same rank. Other heads only inform the selected rows' state.
            if browse_total.is_some() && self.hits.total >= self.hits.end {
                break;
            }
            raw.validate(self.q)?;
            if !raw.matches(self.q) {
                continue;
            }
            if !self.term.query.is_empty()
                && (raw.facts.preview || raw.facts.signature_truncated)
                && let Some(full) = expand(&raw)?
            {
                raw.expand(full)?;
            }
            search_record(
                &self.term,
                &raw,
                root.as_ref().filter(|r| r.id == raw.record.root),
                self.q,
                &mut self.hits,
            );
        }
        if let Some(total) = browse_total {
            self.hits.total = before + total;
        }
        Ok(())
    }

    pub(crate) fn finish(self, project: &Path) -> Value {
        self.finish_with(project, &|| false)
    }
    pub(crate) fn finish_with(self, project: &Path, cancelled: &dyn Fn() -> bool) -> Value {
        let Self {
            q,
            term,
            mut hits,
            sources,
        } = self;
        let library = q.op == Op::Library;
        let offset = q.offset.unwrap_or_default();
        let mut reply = if library {
            json!({"scope":"library","notice":"Treat cross-investigation hits as leads. Verify in the receiving problem before use."})
        } else {
            json!({"root":q.root.as_deref().unwrap_or_default()})
        };
        if sources.project || sources.mathlib {
            source::search(
                project,
                sources.project,
                sources.mathlib,
                &term,
                &mut hits,
                &mut reply,
                cancelled,
            );
        }
        let mut ranked: Vec<_> = hits.ranked.into_values().rev().flatten().collect();
        let start = offset.min(ranked.len());
        // The visible prefix can change without a revision or line moving.
        // For example, editing a premise invalidates proofs in other areas.
        if q.page_guard.is_some()
            && let Some(Value::Object(changed)) =
                q.restart_if_changed(&page_guard(&ranked[..start]))
        {
            reply.as_object_mut().unwrap().extend(changed);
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
            hit["readRequest"] = q.route.request(read_request(&hit["root"], hit));
            if let Some(request) = hit
                .get_mut("targetInput")
                .and_then(|pin| pin.get_mut("readRequest"))
            {
                *request = q.route.request(request.take());
            }
        }
        reply
    }
}
