//! Validate the immutable area log in append order before translating pins.
use super::{Pin, directory, link, read, title};
use crate::{Link, Record};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::Path,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    id: String,
    revision: i64,
    sequence: usize,
    kind: String,
    content: String,
    from: Vec<Pin>,
    updated: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    area: String,
    #[serde(default)]
    agent: String,
    executing: Option<bool>,
    timeout_ms: Option<u32>,
    result: Option<Value>,
}

impl Item {
    fn role(&self) -> Result<&'static str> {
        Ok(match self.kind.as_str() {
            "lean" => "definition",
            "text" if self.area == "Handoffs" => "handoff",
            "text" => "note",
            "artifact" => "artifact",
            "python" | "javascript" | "shell" => "experiment",
            other => bail!("unsupported legacy kind {other}"),
        })
    }

    fn archived_result(&mut self, program: bool) -> Result<Option<Value>> {
        let mut result = self.result.take();
        if program {
            ensure!(
                self.timeout_ms.is_none_or(|t| (1..=30000).contains(&t)),
                "invalid experiment timeout"
            );
            if let Some(data) = &result {
                ensure!(
                    matches!(data["status"].as_str(), Some("finished" | "failed"))
                        && ["output", "stderr", "error", "warning"]
                            .iter()
                            .all(|k| data.get(k).is_none_or(Value::is_string)),
                    "invalid experiment result"
                );
            }
            if self.executing == Some(true) {
                ensure!(result.is_none(), "running experiment already has a result");
                result = Some(json!({"status":"interrupted"}));
            }
        } else {
            ensure!(
                result.is_none() && self.executing.is_none() && self.timeout_ms.is_none(),
                "non-program item includes execution data"
            );
        }
        Ok(result)
    }
}

struct History {
    kind: String,
    positions: Vec<usize>,
}

#[derive(Default)]
pub(super) struct Log {
    pub(super) records: Vec<Record>,
    histories: HashMap<String, History>,
    users: Vec<Vec<usize>>,
    withdrawn: HashSet<usize>,
}

impl Log {
    pub(super) fn load(dir: &Path, root: &str) -> Result<Self> {
        let mut log = Self::default();
        if !directory(dir)? {
            return Ok(log);
        }
        let mut files = BTreeMap::new();
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.extension().and_then(|x| x.to_str()) != Some("json") {
                continue;
            }
            let index = path
                .file_stem()
                .and_then(|x| x.to_str())
                .and_then(|x| x.parse::<usize>().ok())
                .with_context(|| format!("invalid legacy record filename {}", path.display()))?;
            ensure!(
                path == dir.join(format!("{index}.json")),
                "invalid legacy record filename {}",
                path.display()
            );
            files.insert(index, path);
        }
        for (index, path) in files {
            let expected = log.records.len() + 1;
            ensure!(
                index == expected,
                "legacy history in {} is missing record {expected}",
                dir.display()
            );
            read(&path)
                .and_then(|item| log.push(root, item))
                .with_context(|| format!("invalid legacy record {}", path.display()))?;
        }
        Ok(log)
    }

    fn position(&self, pin: &Pin) -> Result<usize> {
        self.histories
            .get(&pin.id)
            .and_then(|h| {
                h.positions
                    .get(usize::try_from(pin.revision).ok()?.checked_sub(1)?)
            })
            .copied()
            .with_context(|| format!("missing {} revision {}", pin.id, pin.revision))
    }

    // Reconstruct legacy withdrawal only to validate the original log.
    // Index edges by revision position. An edit retires the prior revision
    // and all its dependents once, so even long chains take linear time.
    fn withdraw(&mut self, previous: usize) {
        let mut stack = vec![previous];
        while let Some(pos) = stack.pop() {
            if self.withdrawn.insert(pos) {
                stack.append(&mut self.users[pos]);
            }
        }
    }

    fn validate_revision(&mut self, item: &Item) -> Result<()> {
        ensure!(
            item.sequence == self.records.len() + 1,
            "incorrect sequence number"
        );
        if let Some(history) = self.histories.get(&item.id) {
            ensure!(
                history.kind == item.kind && item.revision == history.positions.len() as i64 + 1,
                "invalid kind or revision for {}",
                item.id
            );
            let previous = *history
                .positions
                .last()
                .context("missing previous revision")?;
            self.withdraw(previous);
        } else {
            ensure!(
                item.id == format!("@{}", self.histories.len() + 1) && item.revision == 1,
                "invalid initial ID or revision for {}",
                item.id
            );
        }
        Ok(())
    }

    fn inputs(&mut self, kind: &str, pins: &[Pin]) -> Result<Vec<Link>> {
        let mut links = Vec::with_capacity(pins.len());
        for pin in pins {
            let pos = self.position(pin)?;
            ensure!(
                !self.withdrawn.contains(&pos),
                "stale or cyclic input {} revision {}",
                pin.id,
                pin.revision
            );
            self.users[pos].push(self.records.len());
            let input = &self.records[pos];
            // Legacy Lean assembly only included Lean providers. A script
            // inspiring a proof is provenance, not a required proof premise.
            let relation = match (kind, input.kind.as_str()) {
                ("experiment", _) => "input",
                ("definition", "definition") => "uses",
                ("definition", _) => "inspired_by",
                _ => "related",
            };
            links.push(link(input, relation));
        }
        Ok(links)
    }

    fn push(&mut self, root: &str, mut item: Item) -> Result<()> {
        self.validate_revision(&item)?;
        let kind = item.role()?;
        let program = kind == "experiment";
        let result = item.archived_result(program)?;
        let mut record = Record {
            root: root.into(),
            id: item.id.clone(),
            revision: item.revision,
            version: item.revision,
            kind: kind.into(),
            title: title(&item.title, &item.content, &item.id),
            content: item.content,
            area: item.area,
            language: if program {
                item.kind.clone()
            } else {
                String::new()
            },
            agent: item.agent,
            updated: item.updated,
            links: self.inputs(kind, &item.from)?,
            legacy_result: result,
            ..Default::default()
        };
        let history = self.histories.entry(item.id).or_insert_with(|| History {
            kind: item.kind,
            positions: Vec::new(),
        });
        if let Some(&index) = history.positions.last() {
            let old = &self.records[index];
            if old.same_inputs(&record) && old.legacy_result == record.legacy_result {
                record.version = old.version;
            }
        }
        history.positions.push(self.records.len());
        self.records.push(record);
        self.users.push(Vec::new());
        Ok(())
    }

    pub(super) fn lean_inputs(&self, pins: &[Pin]) -> Result<Vec<Link>> {
        pins.iter()
            .map(|pin| {
                // A notebook may still point at a withdrawn revision. Keep
                // the exact pin so the runtime can surface it for review.
                let record = &self.records[self.position(pin)?];
                ensure!(record.kind == "definition", "non-Lean input {}", pin.id);
                Ok(link(record, "uses"))
            })
            .collect()
    }
}
