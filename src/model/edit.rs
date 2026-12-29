//! Build one revision from validated fields. Preserve existing pins on edits.
use super::{Graph, Kind, Link, Record, area};
use crate::{now, store::Store};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct Pin {
    pub(crate) root: Option<String>,
    pub id: String,
    pub(crate) rel: String,
    pub(crate) revision: Option<i64>,
    pub(crate) version: Option<i64>,
}

// Resolve prose aliases before matching, de-duplicating and saving links.
fn relation(owner: Kind, rel: &str) -> &str {
    match (owner, rel) {
        (Kind::Document | Kind::Argument, "uses") => "input",
        _ => rel,
    }
}

// A proof has a single conclusion, even when its direction changes.
fn group(owner: Kind, rel: &str) -> &str {
    match relation(owner, rel) {
        "refutes" => "proves",
        other => other,
    }
}

impl Pin {
    fn matches(&self, l: &Link, owner: Kind) -> bool {
        self.id == l.id && relation(owner, &self.rel) == l.rel
    }
    fn accepts(&self, revision: i64, version: i64) -> bool {
        self.revision.is_none_or(|v| v == revision) && self.version.is_none_or(|v| v == version)
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Draft {
    pub kind: Option<Kind>,
    pub title: Option<String>,
    pub content: Option<String>,
    pub formal: Option<String>,
    pub modules: Option<Vec<String>>,
    pub area: Option<String>,
    pub name: Option<String>,
    pub tag: Option<String>,
    pub scope: Option<String>,
    pub language: Option<String>,
    pub witness: Option<Value>,
    pub append: Option<String>,
    pub links: Option<Vec<Pin>>,
    pub add_links: Vec<Pin>,
    pub remove_links: Vec<Pin>,
    #[serde(skip)]
    pub replace_relations: Vec<&'static str>,
}

impl Draft {
    /// Only inherited proof inputs are eligible for automatic refresh.
    pub(crate) fn retains_use(&self, link: &Link) -> bool {
        link.rel == "uses"
            && self.links.is_none()
            && !self.replace_relations.contains(&"uses")
            && !self
                .remove_links
                .iter()
                .any(|p| p.matches(link, Kind::Proof))
    }

    /// Titles require a second check against the existing subject. List every
    /// field so adding a new one requires explicitly classifying it.
    pub fn metadata_only(&self) -> bool {
        matches!(self, Self{
            title:_,area:_,tag:_,kind:None,content:None,formal:None,modules:None,
            name:None,scope:None,language:None,witness:None,append:None,links:None,
            add_links,remove_links,replace_relations
        } if add_links.is_empty() && remove_links.is_empty() && replace_relations.is_empty())
    }
}

impl Graph {
    fn links(&self, record: &Record, draft: &Draft, previous_kind: Kind) -> Result<Vec<Link>> {
        let saved = &record.links;
        let additions = draft.links.as_ref().unwrap_or(&draft.add_links);
        // Validate before matching a saved link as well as before resolving
        // a head. Two investigations can both have an @1 at revision 1.
        for pin in additions.iter().chain(&draft.remove_links) {
            ensure!(
                pin.root.as_deref().is_none_or(|owner| owner == record.root),
                "Pin for {} belongs to another investigation. Read it in this investigation first.",
                pin.id
            );
        }
        let mut out = if draft.links.is_none() && draft.replace_relations.is_empty() {
            saved.clone()
        } else {
            Vec::new()
        };
        for pin in &draft.remove_links {
            let mut matches = out.iter().enumerate().filter(|(_, l)| {
                pin.matches(l, previous_kind) && pin.accepts(l.revision, l.version)
            });
            let (index, _) = matches
                .next()
                .context("No matching link to remove. Read its current pin.")?;
            ensure!(
                matches.next().is_none(),
                "Multiple links to {}. Include the revision to remove.",
                pin.id
            );
            out.remove(index);
        }
        ensure!(additions.len() + out.len() <= 512, "Too many links");
        for pin in additions {
            let rel = relation(record.kind, &pin.rel);
            let prior = saved.iter().find(|l| {
                pin.matches(l, record.kind)
                    && pin.revision == Some(l.revision)
                    && pin.version == Some(l.version)
            });
            // Older editorial relations may map to distinct related revisions.
            // Preserve them on round trips without admitting new duplicates.
            ensure!(
                out.iter()
                    .filter(|l| pin.matches(l, record.kind))
                    .all(|existing| rel == "related"
                        && prior.is_some_and(|p| p != existing)
                        && saved.contains(existing)),
                "Repeated {} link to {}",
                rel,
                pin.id
            );
            if let Some(old) = prior {
                out.push(old.clone());
                continue;
            }
            let r = self.get(&pin.id)?;
            ensure!(
                pin.accepts(r.revision, r.version),
                "{} changed. Read revision {} and pass its {{root,id,revision}} before retrying.",
                r.id,
                r.revision
            );
            out.push(Link {
                id: r.id.clone(),
                rel: rel.into(),
                revision: r.revision,
                version: r.version,
            });
        }
        if draft.replace_relations.is_empty() {
            return Ok(out);
        }
        // Refill the original positions, including interleaved link groups.
        // Repeating an identical shortcut must not change the material version.
        let mut merged = Vec::with_capacity(saved.len() + out.len());
        for old in saved {
            if let Some(rel) = draft
                .replace_relations
                .iter()
                .find(|rel| group(previous_kind, rel) == group(previous_kind, &old.rel))
            {
                if let Some(i) = out
                    .iter()
                    .position(|l| group(record.kind, &l.rel) == group(record.kind, rel))
                {
                    merged.push(out.remove(i));
                }
            } else {
                merged.push(old.clone());
            }
        }
        merged.extend(out);
        ensure!(merged.len() <= 512, "Too many links");
        Ok(merged)
    }

    // Work stays with the narrowest branch shared by its named inputs.
    // Background references only guide placement if no input has an area.
    fn inherited_area(&self, links: &[Link]) -> String {
        let areas = links.iter().filter_map(|link| {
            let name = self.get(&link.id).ok()?.area.trim();
            (!name.is_empty()).then_some((link.hard(), name))
        });
        let material = areas.clone().any(|(hard, _)| hard);
        let mut names = areas.filter_map(|(hard, name)| (hard == material).then_some(name));
        let Some(first) = names.next() else {
            return String::new();
        };
        let key = area::key(first);
        let mut depth = key.split(area::SEPARATOR).count();
        for name in names {
            depth = key
                .split(area::SEPARATOR)
                .take(depth)
                .zip(area::key(name).split(area::SEPARATOR))
                .take_while(|(a, b)| a == b)
                .count();
            if depth == 0 {
                return String::new();
            }
        }
        area::branch(first, depth - 1).unwrap_or_default()
    }

    pub fn change(
        &self,
        db: &Store,
        agent: &str,
        old: Option<&Record>,
        mut r: Record,
        draft: &Draft,
    ) -> Result<Record> {
        for (from, into) in [
            (&draft.title, &mut r.title),
            (&draft.content, &mut r.content),
            (&draft.formal, &mut r.formal),
            (&draft.name, &mut r.name),
            (&draft.tag, &mut r.tag),
            (&draft.scope, &mut r.scope),
            (&draft.language, &mut r.language),
        ] {
            if let Some(value) = from {
                into.clone_from(value);
            }
        }
        if r.formal.trim().is_empty() {
            r.formal.clear();
        }
        if let Some(body) = &draft.append {
            ensure!(
                old.is_some() && draft.content.is_none(),
                "Use append only on edits without content"
            );
            if !r.content.is_empty() {
                r.content.push('\n');
            }
            r.content.push_str(body);
        }
        if let Some(modules) = &draft.modules {
            r.modules.clone_from(modules);
        }
        if draft.witness.is_some() {
            r.witness.clone_from(&draft.witness);
        }
        let previous_kind = r.kind;
        // Determine the receiving kind before resolving new links. A new
        // Lean declaration with a conclusion becomes a proof below.
        let mut infer_lean = false;
        if let Some(previous) = old {
            let prose = matches!(previous.kind, Kind::Document | Kind::Argument);
            let kind = match draft.kind {
                Some(kind) => kind,
                None if prose && draft.formal.is_some() => Kind::Statement,
                None if prose && draft.language.as_deref() == Some("lean") => {
                    infer_lean = true;
                    Kind::Definition
                }
                None => r.kind,
            };
            ensure!(
                r.kind == kind || (prose && !matches!(kind, Kind::Problem | Kind::Program)),
                "Only a document can become a statement, definition or proof"
            );
            r.kind = kind;
        } else if r.id != r.root {
            r.kind = draft.kind.context("Missing record kind")?;
        }
        if draft.links.is_some()
            || !draft.add_links.is_empty()
            || !draft.remove_links.is_empty()
            || !draft.replace_relations.is_empty()
        {
            r.links = self.links(&r, draft, previous_kind)?;
        }
        // An edit can supply both the Lean source and its first conclusion.
        if infer_lean && r.target().is_some() {
            r.kind = Kind::Proof;
        } else if r.kind == Kind::Document && r.target().is_some() {
            r.kind = Kind::Argument;
        }
        // An explicit empty area opts out. Edits never silently move a record.
        if let Some(name) = &draft.area {
            r.area = area::normalize(name);
        } else if old.is_none() {
            r.area = self.inherited_area(&r.links);
        }
        // Only refresh a label that we generated. An explicit title can
        // equal the original first line and still be intentional.
        if old.is_none() {
            r.generated_title = r.title.is_empty();
        } else if draft.title.is_some() {
            r.generated_title = false;
        }
        if r.generated_title && (old.is_none() || !draft.metadata_only()) {
            r.title = self.suggest_title(&r);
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
                && previous.kind == Kind::Problem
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

    // Replay only changes the tested revision. All other pins, including
    // program inputs, must still validate. Preserve the original evidence.
    pub fn replay(&self, db: &Store, agent: &str, record: &Record, against: i64) -> Result<Record> {
        ensure!(
            record.witness.is_some(),
            "Only a saved witness can be replayed against a statement"
        );
        let mut r = record.clone();
        let input = r
            .links
            .iter_mut()
            .find(|l| l.rel == "input")
            .context("Missing statement input")?;
        let target = self.current(&input.id)?;
        ensure!(
            against == target.revision,
            "Expected revision {} of {}",
            target.revision,
            target.id
        );
        input.revision = target.revision;
        input.version = target.version;
        r.id = db.next_id(&r.root)?;
        r.legacy_result = None;
        r.tag = "retest".into();
        r.title = format!("Retest {} against {} r{}", record.id, target.id, against);
        self.change(
            db,
            agent,
            None,
            r,
            &Draft {
                kind: Some(Kind::Program),
                area: Some(record.area.clone()),
                ..Default::default()
            },
        )
    }

    fn suggest_title(&self, record: &Record) -> String {
        let first = record
            .content
            .lines()
            .map(str::trim)
            .find(|s| !s.is_empty())
            .unwrap_or(record.formal.trim());
        let title = match record.kind {
            Kind::Proof if !record.name.is_empty() => record.name.clone(),
            Kind::Proof if !first.is_empty() => {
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
            Kind::Definition if !first.is_empty() => {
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
            Kind::Program if !first.is_empty() => {
                let language = match record.language.as_str() {
                    "python" => "Python",
                    "javascript" => "JavaScript",
                    "rust" => "Rust",
                    "shell" => "Shell",
                    other => other,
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
}
