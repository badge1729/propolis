//! Recover the statement and the editable tactic history separately.
use super::{Log, Pin, link, title, valid_id};
use crate::Record;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

#[derive(Deserialize)]
struct Undo {
    draft: Option<String>,
    length: Option<usize>,
    proofs: Option<Vec<Pin>>,
}

#[derive(Deserialize)]
pub(super) struct Book {
    format: u32,
    pub(super) id: String,
    revision: i64,
    lab: Option<String>,
    updated: String,
    notes: Vec<Value>,
    #[serde(default)]
    goal: String,
    #[serde(default)]
    agent: String,
    #[serde(default)]
    research: String,
    #[serde(default)]
    imports: Vec<String>,
    #[serde(default)]
    definitions: Vec<Pin>,
    #[serde(default)]
    proofs: Vec<Pin>,
    draft: Option<String>,
    #[serde(default)]
    history: Vec<Undo>,
}

impl Undo {
    fn previous(self, current: &str, pins: &mut Vec<Pin>) -> Result<String> {
        if let Some(proofs) = self.proofs {
            *pins = proofs;
        }
        match (self.draft, self.length) {
            (Some(text), None) => Ok(text),
            (None, Some(length)) => {
                // JavaScript String.length counts UTF-16 code units. Reject
                // offsets splitting a surrogate pair instead of losing text.
                let units: Vec<_> = current.encode_utf16().take(length).collect();
                ensure!(units.len() == length, "undo offset beyond end of draft");
                String::from_utf16(&units).context("invalid UTF-16 undo offset")
            }
            _ => bail!("invalid undo entry"),
        }
    }
}

impl Book {
    pub(super) fn root(&self, filename: &str) -> Result<&str> {
        ensure!(
            self.id == filename && self.format == 1 && self.revision > 0,
            "invalid notebook identity, revision or format"
        );
        let root = self.lab.as_deref().unwrap_or(&self.id);
        ensure!(valid_id(root), "invalid workspace ID");
        Ok(root)
    }

    pub(super) fn translate(self, root: &str, log: &Log, out: &mut Vec<Record>) -> Result<()> {
        ensure!(
            !self.goal.trim().is_empty() || !self.research.trim().is_empty(),
            "missing goal"
        );
        // A side notebook could include a draft in its first save.
        ensure!(
            self.history.len() <= self.revision as usize,
            "too many undo states"
        );
        let statement = Record {
            root: root.into(),
            revision: 1,
            version: 1,
            kind: if root == self.id {
                "problem"
            } else {
                "statement"
            }
            .into(),
            title: title(&self.goal, &self.research, &self.id),
            id: self.id,
            content: self.goal,
            formal: self.research,
            agent: self.agent,
            updated: self.updated,
            modules: self.imports,
            tag: format!("legacy revision {}", self.revision),
            links: log.lean_inputs(&self.definitions)?,
            ..Default::default()
        };
        let drafts = proof_history(&statement, log, self.draft, self.proofs, self.history)?;
        let notes = self
            .notes
            .into_iter()
            .map(|value| note(&statement, value))
            .collect::<Vec<_>>();
        out.push(statement);
        out.extend(notes);
        out.extend(drafts);
        Ok(())
    }
}

fn note(statement: &Record, value: Value) -> Record {
    let content = value
        .as_str()
        .or_else(|| value["text"].as_str())
        .or_else(|| value["content"].as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string());
    Record {
        root: statement.root.clone(),
        id: Uuid::new_v4().to_string(),
        revision: 1,
        version: 1,
        kind: "note".into(),
        title: title("", &content, &statement.title),
        area: "Notes".into(),
        content,
        agent: statement.agent.clone(),
        updated: statement.updated.clone(),
        links: vec![link(statement, "related")],
        ..Default::default()
    }
}

fn proof_history(
    statement: &Record,
    log: &Log,
    draft: Option<String>,
    mut pins: Vec<Pin>,
    mut history: Vec<Undo>,
) -> Result<Vec<Record>> {
    if draft.is_none() && pins.is_empty() && history.is_empty() {
        return Ok(Vec::new());
    }
    ensure!(
        !statement.formal.trim().is_empty(),
        "draft has no formal target"
    );
    let mut draft = draft.unwrap_or_default();
    let mut drafts = Vec::with_capacity(history.len() + 1);
    let id = Uuid::new_v4().to_string();
    // Preserve the old exported theorem name for a fresh verification.
    let name = format!("PropolisGoal_{}", statement.id.replace('-', ""));
    let proof_title = title(&format!("Proof of {}", statement.title), "", &statement.id);
    loop {
        let mut links = vec![link(statement, "proves")];
        links.extend(log.lean_inputs(&pins)?);
        let revision = history.len() as i64 + 1;
        let proof = Record {
            root: statement.root.clone(),
            id: id.clone(),
            revision,
            version: revision,
            kind: "proof".into(),
            name: name.clone(),
            title: proof_title.clone(),
            content: draft,
            links,
            agent: statement.agent.clone(),
            updated: statement.updated.clone(),
            ..Default::default()
        };
        let Some(undo) = history.pop() else {
            drafts.push(proof);
            break;
        };
        draft = undo.previous(&proof.content, &mut pins)?;
        drafts.push(proof);
    }
    drafts.reverse();
    Ok(drafts)
}
