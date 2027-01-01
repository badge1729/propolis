//! Archive v2. The line format is a public contract, independent of storage tables.
//! Rebuild derived state using the same insertions used for ordinary edits.
use super::*;
use crate::{Body, Link, Statement};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read};

pub(crate) const LINE_LIMIT: usize = 256 << 20;

// A live write must leave enough room for its envelope in research.jsonl.
pub(crate) fn check_size(bytes: usize) -> Result<()> {
    ensure!(
        bytes <= LINE_LIMIT,
        "Research entry exceeds 256 MiB. Split the document or reduce the job's inputs or output."
    );
    Ok(())
}

/// Reject an oversized dependency closure while it is collected. Counting the
/// encoded bytes also covers strings that expand sixfold when JSON escaped.
#[derive(Default)]
pub(crate) struct InputSize(usize);

impl InputSize {
    pub fn push<T: Serialize>(&mut self, inputs: &mut Vec<T>, input: T) -> Result<()> {
        serde_json::to_writer(&mut *self, &input)?;
        check_size(self.0)?;
        inputs.push(input);
        Ok(())
    }
}

impl std::io::Write for InputSize {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len());
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn aggregate_budget_counts_escaped_bytes_before_retaining_an_input() -> Result<()> {
    let mut size = InputSize(LINE_LIMIT - 12);
    let mut inputs = vec![];
    size.push(&mut inputs, "π")?;
    size.push(&mut inputs, "\0")?;
    assert_eq!(size.0, LINE_LIMIT);
    assert!(size.push(&mut inputs, "").is_err());
    assert_eq!(inputs, ["π", "\0"]);
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
enum Entry {
    Revision(Box<Revision>),
    Seal {
        root: String,
        version: i64,
        hash: String,
    },
    Attempt(Box<ArchivedAttempt>),
    Event {
        sequence: i64,
        #[serde(with = "ActivityV2")]
        data: Activity,
    },
}

// These types define the published v2 vocabulary. Only the conversions below
// depend on the workspace model. Keep field order stable for historical files.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    id: String,
    root: String,
    revision: i64,
    version: i64,
    kind: String,
    formal: String,
    modules: Vec<String>,
    name: String,
    language: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    witness: Option<Value>,
    title: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    generated_title: bool,
    content: String,
    area: String,
    agent: String,
    updated: String,
    scope: String,
    tag: String,
    links: Vec<Pin>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    id: String,
    rel: String,
    revision: i64,
    version: i64,
}

impl From<Record> for Revision {
    fn from(r: Record) -> Self {
        let kind = match r.kind() {
            Kind::Problem => "problem",
            Kind::Statement => "statement",
            Kind::Proof => "proof",
            Kind::Definition => "definition",
            Kind::Document => "note",
            Kind::Argument => "argument",
            Kind::Program => "experiment",
        };
        Self {
            kind: kind.into(),
            formal: r.formal().into(),
            modules: r.modules().to_vec(),
            name: r.name().into(),
            language: r.language().into(),
            witness: r.witness().cloned(),
            id: r.id,
            root: r.root,
            revision: r.revision,
            version: r.version,
            title: r.title,
            generated_title: r.generated_title,
            content: r.content,
            area: r.area,
            agent: r.agent,
            updated: r.updated,
            scope: r.scope,
            tag: r.tag,
            links: r
                .links
                .into_iter()
                .map(|l| Pin {
                    id: l.id,
                    rel: l.rel,
                    revision: l.revision,
                    version: l.version,
                })
                .collect(),
        }
    }
}

impl Revision {
    fn into_record(self) -> Result<Record> {
        let statement = Statement {
            formal: self.formal,
            modules: self.modules,
        };
        ensure!(
            matches!(self.kind.as_str(), "problem" | "statement")
                || statement == Statement::default(),
            "Unexpected statement"
        );
        ensure!(
            self.kind == "proof" || self.name.is_empty(),
            "Unexpected theorem name"
        );
        ensure!(
            self.kind == "experiment" || self.witness.is_none(),
            "Unexpected witness"
        );
        let explicit_lean = self.language == "lean";
        ensure!(
            self.kind == "experiment"
                || self.language.is_empty()
                || explicit_lean && matches!(self.kind.as_str(), "definition" | "proof"),
            "Unexpected language"
        );
        let body = match self.kind.as_str() {
            "problem" => Body::Problem(statement),
            "statement" => Body::Statement(statement),
            "note" => Body::Document,
            "argument" => Body::Argument,
            "proof" => Body::Proof {
                name: self.name,
                explicit_lean,
            },
            "definition" => Body::Definition { explicit_lean },
            "experiment" => Body::Program {
                language: self.language,
                witness: self.witness,
            },
            _ => anyhow::bail!("Unknown v2 record kind"),
        };
        Ok(Record {
            body,
            id: self.id,
            root: self.root,
            revision: self.revision,
            version: self.version,
            title: self.title,
            generated_title: self.generated_title,
            content: self.content,
            area: self.area,
            agent: self.agent,
            updated: self.updated,
            scope: self.scope,
            tag: self.tag,
            links: self
                .links
                .into_iter()
                .map(|l| Link {
                    id: l.id,
                    rel: l.rel,
                    revision: l.revision,
                    version: l.version,
                })
                .collect(),
        })
    }
}

// Remote derives pin the v2 field names, defaults and omissions here. A change
// to a storage serializer cannot change these envelopes. The worker owns the
// opaque request and result payloads, which still pass through evidence checks.
#[derive(Serialize, Deserialize)]
#[serde(remote = "Activity")]
struct ActivityV2 {
    agent: Option<String>,
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    job: Option<String>,
    kind: String,
    revision: i64,
    root: String,
    status: String,
    title: Option<String>,
    updated: Option<String>,
    #[serde(flatten)]
    extra: std::collections::BTreeMap<String, Value>,
}

#[derive(Serialize, Deserialize)]
struct ArchivedAttempt(#[serde(with = "AttemptV2")] Attempt);

#[derive(Serialize, Deserialize)]
#[serde(remote = "Attempt", rename_all = "camelCase")]
struct AttemptV2 {
    id: String,
    root: String,
    subject: String,
    lane: Lane,
    revision: i64,
    version: i64,
    status: Phase,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    scratch: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    scoped: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    requires: Vec<JobLink>,
    #[serde(skip_serializing_if = "Option::is_none")]
    objective_version: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    objective_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    objective_revision: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    outcome: Option<Outcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    environment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<crate::lean::Mode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    submitted: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    updated: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    starting: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    started: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timeout_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    elapsed_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<JobLink>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pins: Option<Vec<JobLink>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    witness: Option<Value>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    request: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Box<WorkerResult>>,
    #[serde(flatten)]
    extensions: std::collections::BTreeMap<String, Value>,
}

impl Attempt {
    fn restore(self, store: &Store) -> Result<()> {
        ensure!(
            !self.status.active() && self.outcome.is_some(),
            "Expected a terminal attempt with an outcome"
        );
        ensure!(
            ["epoch", "inputHash", "resultHash"]
                .iter()
                .all(|key| !self.extensions.contains_key(*key)),
            "Unexpected service state"
        );
        let mut job = Job {
            attempt: self,
            epoch: None,
            input_hash: None,
            result_hash: None,
        };
        let request = std::mem::take(&mut job.request);
        ensure!(!request.is_null(), "Missing job request");
        let result = job.take_result()?;
        store.insert_attempt(&mut job, &request, Some(&result))
    }
}

impl Store {
    // Only open the already audited, disposable snapshot. Normal recovery marks
    // active attempts interrupted without changing the service that owns them.
    pub(crate) fn export_research(
        project: &Path,
        emit_line: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        Self::audit(project)?;
        Self::open(project, false)?.stream_research(emit_line)
    }

    pub(super) fn digest_snapshot(&self) -> Result<String> {
        use sha2::{Digest, Sha256};
        self.audit_snapshot()?;
        let mut hash = Sha256::new();
        self.stream_research(|line| {
            hash.update(line);
            Ok(())
        })?;
        Ok(hex::encode(hash.finalize()))
    }

    fn stream_research(&self, mut emit_line: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        let store = self;
        let mut emit = |entry| -> Result<()> {
            let mut line = serde_json::to_vec(&entry)?;
            line.push(b'\n');
            check_size(line.len())?;
            emit_line(&line)
        };
        let mut query = store
            .db
            .prepare("SELECT root,id,revision,version,data FROM records ORDER BY rowid")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            emit(Entry::Revision(Box::new(store.decode_record(row)?.into())))?;
        }
        let mut query = store
            .db
            .prepare("SELECT root,version,objective_hash FROM sealed ORDER BY root,version")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            emit(Entry::Seal {
                root: row.get(0)?,
                version: row.get(1)?,
                hash: row.get(2)?,
            })?;
        }
        let mut query = store.db.prepare("SELECT id FROM jobs ORDER BY rowid")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let attempt = store.job(row.get_ref(0)?.as_str()?, true)?.attempt;
            emit(Entry::Attempt(Box::new(ArchivedAttempt(attempt))))?;
        }
        let mut query = store
            .db
            .prepare("SELECT seq,data FROM events ORDER BY seq")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            emit(Entry::Event {
                sequence: row.get(0)?,
                data: serde_json::from_str(row.get_ref(1)?.as_str()?)?,
            })?;
        }
        Ok(())
    }

    pub(crate) fn import_research(project: &Path, file: File) -> Result<()> {
        let store = Self::open(project, false)?;
        let tx = store.transaction()?;
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        let mut last_event = 0;
        for n in 1u64.. {
            line.clear();
            if reader
                .by_ref()
                .take(LINE_LIMIT as u64 + 1)
                .read_until(b'\n', &mut line)?
                == 0
            {
                break;
            }
            check_size(line.len()).with_context(|| format!("Research entry {n}"))?;
            let entry: Entry = serde_json::from_slice(&line)
                .with_context(|| format!("Invalid research entry {n}"))?;
            if let Entry::Event { sequence, .. } = &entry {
                ensure!(*sequence > last_event, "Events out of order at entry {n}");
                last_event = *sequence;
            }
            store
                .import_entry(entry)
                .with_context(|| format!("Invalid research entry {n}"))?;
        }
        tx.commit()?;
        Ok(())
    }

    fn import_entry(&self, entry: Entry) -> Result<()> {
        match entry {
            Entry::Revision(record) => {
                ensure!(
                    !record.root.is_empty()
                        && !record.id.is_empty()
                        && record.revision > 0
                        && record.version > 0
                        && record.version <= record.revision,
                    "Invalid revision identity"
                );
                self.insert_revision(&record.into_record()?)?;
            }
            Entry::Seal {
                root,
                version,
                hash,
            } => {
                self.db.execute(
                    "INSERT INTO sealed(root,version,objective_hash) VALUES(?1,?2,?3)",
                    params![root, version, hash],
                )?;
            }
            Entry::Attempt(attempt) => attempt.0.restore(self)?,
            Entry::Event { sequence, data } => {
                ensure!(
                    sequence > 0 && !data.extra.contains_key("seq"),
                    "Invalid event sequence"
                );
                self.db.execute(
                    "INSERT INTO events(seq,root,id,revision,data) VALUES(?1,?2,?3,?4,?5)",
                    params![
                        sequence,
                        data.root,
                        data.id,
                        data.revision,
                        serde_json::to_string(&data)?
                    ],
                )?;
            }
        }
        Ok(())
    }
}
