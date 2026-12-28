//! Read-only import of format-1 notebooks and immutable area logs.
//! The caller commits this batch atomically. Old live sessions, traces and
//! check markers are deliberately ignored. No computation is launched here.
mod area;
mod notebooks;
#[cfg(test)]
mod tests;

use crate::{Link, Record};
use anyhow::{Context, Result, ensure};
use area::Log;
use notebooks::Book;
use serde::Deserialize;
use std::{collections::BTreeMap, fs, io::ErrorKind, path::Path};
use uuid::Uuid;

#[derive(Deserialize)]
struct Pin {
    id: String,
    revision: i64,
}

fn valid_id(id: &str) -> bool {
    Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id)
}

fn title(preferred: &str, content: &str, fallback: &str) -> String {
    if !preferred.trim().is_empty() {
        return preferred[..preferred.floor_char_boundary(1024)].to_owned();
    }
    content
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or(fallback)
        .chars()
        .take(80)
        .collect()
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    ensure!(
        fs::symlink_metadata(path)?.is_file(),
        "expected a regular JSON file"
    );
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn directory(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(meta.is_dir(), "expected a directory at {}", path.display());
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("cannot inspect {}", path.display())),
    }
}

/// Import one named investigation or every investigation in a project.
pub fn load(project: &Path, selected_root: Option<&str>) -> Result<Vec<Record>> {
    if let Some(id) = selected_root {
        ensure!(valid_id(id), "select a legacy workspace by its UUID");
    }
    let source = project.join(".propolis-workspace");
    ensure!(directory(&source)?, "missing {}", source.display());
    let groups = notebooks(&source, selected_root)?;
    let areas = source.join("areas");
    check_orphans(&areas, &groups, selected_root)?;
    ensure!(
        !groups.is_empty(),
        "no matching legacy notebooks in {}",
        source.display()
    );
    let mut batch = Vec::new();
    for (root, mut books) in groups {
        books.sort_by(|a, b| (a.id != root, &a.id).cmp(&(b.id != root, &b.id)));
        ensure!(books[0].id == root, "missing root notebook {root}.json");
        let log = Log::load(&areas.join(&root), &root)?;
        let mut notebooks = Vec::new();
        for book in books {
            let id = book.id.clone();
            book.translate(&root, &log, &mut notebooks)
                .with_context(|| format!("invalid notebook {id}.json"))?;
        }
        // Root first, then the original append order, then detached drafts.
        let mut records = notebooks.into_iter();
        batch.extend(records.next());
        batch.extend(log.records);
        batch.extend(records);
    }
    Ok(batch)
}

fn notebooks(source: &Path, selected_root: Option<&str>) -> Result<BTreeMap<String, Vec<Book>>> {
    let mut groups: BTreeMap<String, Vec<Book>> = BTreeMap::new();
    for entry in fs::read_dir(source)? {
        let path = entry?.path();
        let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if path.extension().and_then(|s| s.to_str()) != Some("json") || !valid_id(id) {
            continue;
        }
        let book: Book =
            read(&path).with_context(|| format!("invalid notebook {}", path.display()))?;
        let root = book
            .root(id)
            .with_context(|| format!("invalid notebook {}", path.display()))?;
        if selected_root.is_none_or(|requested| requested == root) {
            groups.entry(root.to_owned()).or_default().push(book);
        }
    }
    Ok(groups)
}

fn check_orphans(
    areas: &Path,
    groups: &BTreeMap<String, Vec<Book>>,
    selected_root: Option<&str>,
) -> Result<()> {
    if directory(areas)? {
        // An orphan log may indicate the loss of an entire investigation.
        for entry in fs::read_dir(areas)? {
            let name = entry?.file_name();
            let Some(root) = name.to_str().filter(|s| valid_id(s)) else {
                continue;
            };
            if selected_root.is_none_or(|requested| requested == root) {
                ensure!(
                    groups.contains_key(root),
                    "missing root notebook {root}.json for legacy log"
                );
            }
        }
    }
    Ok(())
}

fn link(input: &Record, rel: &str) -> Link {
    Link {
        id: input.id.clone(),
        revision: input.revision,
        version: input.version,
        rel: rel.into(),
    }
}
