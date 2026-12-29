//! Construct a candidate revision. The caller owns persistence and rollback.
use super::{Graph, Link, RELS, Record, primitive, require_revision};
use crate::{now, protocol::Op, store::Store};
use anyhow::{Context, Result, ensure};
use serde_json::Value;

impl Graph {
    fn links(&self, q: &Value, saved: &[Link]) -> Result<Vec<Link>> {
        let patch = q.get("links").is_none();
        let mut out = if patch { saved.to_vec() } else { Vec::new() };
        if let Some(removals) = q["removeLinks"].as_array() {
            for row in removals {
                let index = out
                    .iter()
                    .position(|l| row["id"] == l.id && row["rel"] == l.rel)
                    .context("No matching link to remove")?;
                let link = &out[index];
                ensure!(
                    row.get("revision").is_none_or(|v| v == link.revision)
                        && row.get("version").is_none_or(|v| v == link.version),
                    "Pin for {} changed. Read the link before removing it.",
                    link.id
                );
                out.remove(index);
            }
        }
        let Some(rows) = q[if patch { "addLinks" } else { "links" }].as_array() else {
            return Ok(out);
        };
        ensure!(rows.len() + out.len() <= 512, "Too many links");
        for row in rows {
            let rel = row["rel"].as_str().context("Each link needs a rel")?;
            ensure!(RELS.contains(&rel), "Unknown link relation {rel}");
            let id = row["id"].as_str().context("Each link needs an id")?;
            ensure!(
                !out.iter().any(|l: &Link| l.id == id && l.rel == rel),
                "Repeated {rel} link to {}",
                id
            );
            // Preserve an exact existing pin. New pins always use current heads.
            if let Some(link) = saved.iter().find(|l| {
                l.rel == rel
                    && l.id == id
                    && row["revision"] == l.revision
                    && row["version"] == l.version
            }) {
                out.push(link.clone());
                continue;
            }
            let r = self.get(id)?;
            ensure!(
                row.get("revision").is_none_or(|rev| rev == r.revision)
                    && row.get("version").is_none_or(|v| v == r.version),
                "{} changed. Read revision {} before retrying.",
                r.id,
                r.revision
            );
            out.push(Link {
                id: r.id.clone(),
                rel: rel.into(),
                version: r.version,
                revision: r.revision,
            });
        }
        Ok(out)
    }

    pub fn change(&self, db: &Store, op: Op, root: &str, agent: &str, q: &Value) -> Result<Record> {
        let old = if matches!(op, Op::Edit | Op::Restore) {
            let record = self.get(q["id"].as_str().context("Missing id")?)?;
            require_revision(q, record)?;
            Some(record)
        } else {
            None
        };
        let mut r = match old {
            Some(existing) if op == Op::Restore => {
                let rev = q["fromRevision"].as_i64().context("Provide fromRevision")?;
                db.record(root, &existing.id, rev)?
            }
            Some(existing) => existing.clone(),
            None if op == Op::Start => Record {
                id: root.into(),
                root: root.into(),
                kind: "problem".into(),
                ..Record::default()
            },
            None => Record {
                id: db.next_id(root)?,
                root: root.into(),
                kind: q["kind"].as_str().context("Provide kind")?.into(),
                ..Record::default()
            },
        };
        if op != Op::Restore {
            self.apply_fields(&mut r, q, old.is_some())?;
        }
        if old.is_none() {
            if q.get("area").is_none() {
                // A single shared line of inquiry is unambiguous. An explicit
                // empty area opts out, and edits never silently move a record.
                let mut areas = r.links.iter().filter_map(|link| {
                    let area = &self.get(&link.id).ok()?.area;
                    (!area.trim().is_empty()).then_some(area)
                });
                if let Some(first) = areas.next()
                    && areas.all(|next| next == first)
                {
                    r.area.clone_from(first);
                }
            }
            if r.title.is_empty() {
                r.title = self.suggest_title(&r);
            }
        }
        r.updated = now();
        r.agent = agent.into();
        r.revision = match old {
            Some(previous) => previous.next_revision()?,
            None => 1,
        };
        if let Some(previous) = old.filter(|previous| r.same_inputs(previous)) {
            r.version = previous.version;
        } else {
            if let Some(previous) = old
                && previous.kind == "problem"
                && db.sealed(previous)?
            {
                anyhow::bail!(
                    "This objective is pinned. Write a new statement to study another target."
                );
            }
            r.version = r.revision;
            r.legacy_result = None;
        }
        self.validate(db, &r, old)?;
        Ok(r)
    }

    fn suggest_title(&self, record: &Record) -> String {
        let first = record
            .content
            .lines()
            .map(str::trim)
            .find(|s| !s.is_empty())
            .unwrap_or(record.formal.trim());
        let title = match record.kind.as_str() {
            "proof" if !record.name.is_empty() => record.name.clone(),
            "proof" if !first.is_empty() => {
                let Some(target) = record.target() else {
                    return String::new();
                };
                let action = if target.rel == "refutes" {
                    "Refutation attempt"
                } else {
                    "Proof attempt"
                };
                let goal = self.get(&target.id).map_or(&target.id, |goal| &goal.title);
                format!("{action} · {goal}")
            }
            "definition" if !first.is_empty() => {
                let declaration = record.content.lines().find_map(|line| {
                    let mut words = line.split_whitespace();
                    match words.next()? {
                        "def" | "abbrev" | "structure" | "inductive" | "class" | "theorem"
                        | "lemma" => words.next(),
                        _ => None,
                    }
                });
                format!("Lean declarations · {}", declaration.unwrap_or(&record.id))
            }
            "experiment" if !first.is_empty() => {
                let language = match record.language.as_str() {
                    "python" => "Python",
                    "javascript" => "JavaScript",
                    "rust" => "Rust",
                    _ => "Shell",
                };
                format!("{language} experiment {}", record.id)
            }
            _ => first
                .trim_start_matches('#')
                .strip_prefix(' ')
                .unwrap_or(first)
                .trim_start()
                .to_owned(),
        };
        title.chars().take(80).collect()
    }

    fn apply_fields(&self, r: &mut Record, q: &Value, editing: bool) -> Result<()> {
        for (key, field) in [
            ("title", &mut r.title),
            ("content", &mut r.content),
            ("formal", &mut r.formal),
            ("name", &mut r.name),
            ("tag", &mut r.tag),
            ("area", &mut r.area),
            ("scope", &mut r.scope),
            ("language", &mut r.language),
        ] {
            if let Some(v) = q.get(key) {
                *field = v
                    .as_str()
                    .with_context(|| format!("{key} must be text"))?
                    .into()
            }
        }
        if let Some(v) = q.get("modules") {
            r.modules = serde::Deserialize::deserialize(v)?
        }
        if q.get("links").is_some() || q.get("addLinks").is_some() || q.get("removeLinks").is_some()
        {
            r.links = self.links(q, &r.links)?
        }
        if editing {
            r.edit_kind(q)?;
        }
        if let Some(v) = q.get("append") {
            ensure!(
                editing && q.get("content").is_none(),
                "Use append only on edits without content"
            );
            if !r.content.is_empty() {
                r.content.push('\n')
            }
            r.content
                .push_str(v.as_str().context("append must be text")?);
        }

        Ok(())
    }
}

impl Record {
    // Resolve the role after applying links, so formalizing an existing
    // argument and formalizing a note with a new target work identically.
    fn edit_kind(&mut self, q: &Value) -> Result<()> {
        let prose = primitive(&self.kind) == "document" && self.kind != "definition";
        let kind = match q["kind"].as_str() {
            Some(kind) if kind == self.kind => return Ok(()),
            Some(kind) => {
                ensure!(
                    prose
                        && matches!(primitive(kind), "document" | "statement" | "proof")
                        && kind != "problem",
                    "Only a prose document can change role or become a statement, Lean declaration or proof"
                );
                kind
            }
            None if !prose => return Ok(()),
            None if q.get("formal").is_some() => "statement",
            None if q["language"] == "lean" && self.target().is_some() => "proof",
            None if q["language"] == "lean" => "definition",
            None => return Ok(()),
        };
        self.kind = kind.into();
        Ok(())
    }
}
