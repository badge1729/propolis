//! Search results are evidence pointers. Only compiler-reported declarations
//! from current formal work in this investigation can supply reusable pins.
use super::{
    archived, array, card, label, matches_filter, option, paginate, read_request, result, short,
    stale, text,
};
use anyhow::{Result, ensure};
use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

mod source;

// Common mathematical terms can match thousands of declarations. Within
// each score keep just enough hits to serve the requested page, in order.
struct Results {
    end: usize,
    total: usize,
    ranked: BTreeMap<u8, Vec<Value>>,
}
impl Results {
    fn push(&mut self, score: u8, hit: impl FnOnce() -> Value) {
        self.total += 1;
        let bucket = self.ranked.entry(score).or_default();
        if bucket.len() < self.end {
            bucket.push(hit());
        }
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

fn search_record<'r>(term: &Term, row: &'r Value, library: bool, hits: &mut Results) {
    let kind = text(row, "kind");
    let checked = !stale(row)
        && matches!(
            (kind, text(row, "status")),
            ("definition", "checked") | ("proof", "replayed" | "refuted")
        );
    let mut score = if term.query.is_empty() {
        1u8
    } else if text(row, "id") == term.query {
        100
    } else {
        0
    };
    let mut best = ("", label(row), 0);
    let mut symbol = None;
    if score == 0 {
        let mut name_match = |name: &str, line: Option<u64>| {
            if name.is_empty() {
                return;
            }
            if let Some(weight) = term.symbol_score(name)
                && weight > score
            {
                score = weight;
                symbol = Some((name.to_owned(), line));
            }
        };
        for entry in array(&row["check"], "exports") {
            name_match(
                entry.as_str().unwrap_or_else(|| text(entry, "name")),
                entry["line"].as_u64(),
            );
        }
        name_match(text(row, "name"), None);
        let mut examine = |field: &'static str, src: &'r str, base: u8| {
            if !src.is_empty()
                && let Some((rank, at)) = term.passage(src)
            {
                let weight = base + rank * 3;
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
        examine("kind", crate::model::primitive(kind), 16);
        for module in array(row, "modules") {
            examine("modules", module.as_str().unwrap_or_default(), 26);
        }
        examine("content", text(row, "content"), 30);
        examine("error", text(&row["check"], "error"), 22);
        for field in ["output", "stderr", "error", "warning"] {
            examine(field, text(result(row), field), 24);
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
    if score < 100 && !term.query.is_empty() {
        if checked {
            score += 8;
        } else if stale(row) {
            score = score.saturating_sub(15);
        }
    }
    // Only build a card or scan a source line for a result that can reach the page.
    hits.push(score, || {
        let mut hit = card(row);
        hit["root"] = row["root"].clone();
        if library {
            hit["leadOnly"] = json!(true);
        } else if checked {
            hit["pin"] = json!({"id":row["id"],"revision":row["revision"]});
        }
        if archived(row) {
            hit["archived"] = json!(true);
        }
        if let Some((name, line)) = symbol {
            hit["name"] = json!(name);
            if let Some(n) = line {
                hit["line"] = json!(n);
                if let Some(decl) = text(row, "content")
                    .lines()
                    .nth(n.saturating_sub(1) as usize)
                {
                    hit["snippet"] = json!(short(decl, 240));
                }
            }
        } else if !best.0.is_empty() {
            let (snippet, line) = passage(best.1, best.2);
            hit["field"] = json!(best.0);
            hit["snippet"] = json!(snippet);
            if best.0 == "content" {
                hit["line"] = json!(line);
            }
        }
        hit
    });
}

pub(super) fn find(project: &Path, q: &Value, records: &[Value]) -> Result<Value> {
    let library = q["op"] == "library";
    let pattern = text(q, "query").trim();
    let term = Term::new(pattern)?;
    let limit = option(q, "limit", 12, 1, crate::protocol::MAX_SEARCH_HITS)?;
    let offset = option(q, "offset", 0, 0, usize::MAX)?;
    let mut hits = Results {
        end: offset.saturating_add(limit),
        total: 0,
        ranked: BTreeMap::new(),
    };
    for row in records.iter().rev().filter(|row| matches_filter(q, row)) {
        search_record(&term, row, library, &mut hits);
    }
    let mut reply = if library {
        json!({"scope":"library","notice":"Treat cross-investigation hits as leads. Verify in the receiving problem before use."})
    } else {
        json!({"root":q["root"]})
    };
    // A query-free request browses records. Only walk the project when
    // searching or explicitly listing source files.
    if (!library || q["projectFiles"] == true || q["kind"] == "file")
        && q["projectFiles"] != false
        && (!pattern.is_empty() || q["kind"] == "file")
        && text(q, "area").is_empty()
        && text(q, "role").is_empty()
        && matches!(text(q, "kind"), "" | "file")
    {
        let skipped = source::project_hits(project, &term, &mut hits);
        if skipped > 0 {
            reply["skippedPaths"] = json!(skipped);
        }
    }
    reply["hits"] = Value::Array(
        hits.ranked
            .into_values()
            .rev()
            .flatten()
            .skip(offset)
            .take(limit)
            .collect(),
    );
    let roots: HashMap<_, _> = records
        .iter()
        .filter(|r| r["kind"] == "problem")
        .map(|r| (text(r, "id"), r))
        .collect();
    for hit in reply["hits"].as_array_mut().unwrap() {
        if hit["kind"] == "file" {
            continue;
        }
        hit["readRequest"] = read_request(&hit["root"], hit);
        if let Some(root) = roots.get(text(hit, "root")) {
            if library {
                hit["investigation"] = json!(short(label(root), 120));
            }
            // A name match in today's definition is distinct from the exact
            // revision used to formulate the original question.
            if let Some(link) = array(root, "links").iter().find(|l| {
                l["pinned"] == true && l["id"] == hit["id"] && l["revision"] != hit["revision"]
            }) {
                hit["targetInput"] = json!({
                    "revision":link["revision"],"pinned":true,
                    "readRequest":read_request(&hit["root"],link)
                });
            }
        }
    }
    paginate(q, &mut reply, hits.end, hits.total);
    Ok(reply)
}
