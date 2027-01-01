//! Translate validated input into workspace commands and resumable queries.
use super::{Op, describe, guide, validate_request};
use crate::{
    Kind,
    model::{Draft, area},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug)]
pub(crate) enum Command {
    Answer(Value),
    Open {
        agent: String,
        seed: Box<Draft>,
        distinct: bool,
        resume: Query,
    },
    Query(Query),
    Search(Query, SearchSources),
    Change(Box<Mutation>),
    Wait {
        query: Query,
        timeout: Option<u64>,
    },
    Cancel {
        root: Option<String>,
        job: String,
    },
}

// Queries are also returned as continuations. Preserve absent filters, in
// particular projectFiles:false, which differs from its default.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Query {
    pub op: Op,
    pub root: Option<String>,
    // Navigation can be handed to a different agent. Keep its reader's identity local.
    #[serde(skip_serializing)]
    pub agent: Option<String>,
    pub id: Option<String>,
    pub revision: Option<i64>,
    pub job: Option<String>,
    pub field: Option<String>,
    #[serde(deserialize_with = "area::filter")]
    pub area: Option<area::Filter>,
    pub kind: Option<String>,
    #[serde(flatten)]
    pub search: SearchOptions,
    pub layer: Option<String>,
    pub depth: Option<usize>,
    pub since: Option<i64>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    pub page_guard: Option<String>,
    pub budget: Option<usize>,
    pub wait_ms: Option<u64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub compact: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub detail: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub review: bool,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct SearchOptions {
    #[serde(rename = "query")]
    pub term: Option<String>,
    pub project_files: Option<bool>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mathlib: bool,
}

impl SearchOptions {
    pub fn term(&self) -> &str {
        self.term.as_deref().unwrap_or_default().trim()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContextMode {
    Summary,
    Focus,
    Dependents,
    Review,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SearchSources {
    pub records: bool,
    pub project: bool,
    pub mathlib: bool,
}

impl Query {
    pub fn context_mode(&self) -> ContextMode {
        if self.review {
            ContextMode::Review
        } else if self.op != Op::Context || self.id.is_none() {
            ContextMode::Summary
        } else if self.limit.is_some() || self.offset.is_some() || self.page_guard.is_some() {
            ContextMode::Dependents
        } else if self.area.is_none() {
            ContextMode::Focus
        } else {
            ContextMode::Summary
        }
    }

    // An empty term browses records unless the caller explicitly lists files.
    pub fn search_sources(&self) -> Result<SearchSources> {
        let files = self.kind.as_deref() == Some("file");
        let term = !self.search.term().is_empty();
        ensure!(!self.search.mathlib || term, "Provide a mathlib query");
        ensure!(
            !(files || self.search.mathlib || self.search.project_files == Some(true))
                || self.area.is_none() && (self.kind.is_none() || files),
            "Source search requires no area and either kind:file or no kind"
        );
        let project = self.search.project_files.unwrap_or(
            files || (self.op == Op::Search && self.kind.is_none() && self.area.is_none() && term),
        );
        ensure!(
            !files || project || self.search.mathlib,
            "Allow project files or enable mathlib to search files"
        );
        ensure!(
            !project || term || files,
            "Provide a query or use kind:file to list project files"
        );
        Ok(SearchSources {
            records: !files,
            project,
            mathlib: self.search.mathlib,
        })
    }

    pub fn search_end(&self) -> usize {
        self.offset
            .unwrap_or_default()
            .saturating_add(self.limit.unwrap_or(12))
    }

    pub fn browse_prefix(&self) -> Option<usize> {
        // Proof lists and text searches must be ranked before paging.
        (matches!(self.op, Op::Search | Op::Library)
            && self.area.is_none()
            && self.kind.as_deref() != Some("proof")
            && self.search.term().is_empty())
        .then(|| self.search_end())
    }

    pub fn budget(&self) -> usize {
        self.budget.unwrap_or(crate::reading::DEFAULT_BUDGET)
    }
    pub fn id(&self) -> Result<&str> {
        self.id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .context("Provide id")
    }
    pub fn request(&self) -> Value {
        let mut next = serde_json::json!(self);
        next.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        next
    }
    pub fn restart_if_changed(&self, guard: &str) -> Option<Value> {
        self.page_guard
            .as_deref()
            .filter(|old| *old != guard)
            .map(|_| {
                let mut restart = self.request();
                let fields = restart.as_object_mut().unwrap();
                fields.remove("offset");
                fields.remove("pageGuard");
                serde_json::json!({"status":"changed","restartRequest":restart})
            })
    }
    pub fn next_page(&self, offset: usize) -> Value {
        let mut next = self.request();
        next["offset"] = offset.into();
        next
    }
}

#[derive(Debug)]
pub(crate) struct Revision {
    pub id: String,
    pub revision: i64,
}

#[derive(Debug)]
pub(crate) enum Subject {
    New,
    Edit(Revision),
    Restore(Revision, i64),
    Saved(Revision),
    FinalProof {
        id: String,
        revision: Option<i64>,
        paper: Option<Box<crate::publication::Request>>,
    },
    Retest(Revision, i64),
}

#[derive(Debug)]
pub(crate) enum Execution {
    Save,
    Run {
        output_limit: u64,
    },
    Pin,
    Check {
        mode: crate::lean::Mode,
        compare_to: Option<String>,
    },
}

impl Execution {
    pub(crate) fn uses_lean(&self) -> bool {
        matches!(self, Self::Pin | Self::Check { .. })
    }
}

#[derive(Debug)]
pub(crate) struct Mutation {
    pub root: Option<String>,
    pub agent: String,
    pub subject: Subject,
    pub draft: Draft,
    pub execution: Execution,
    pub scratch: bool,
    pub wait: bool,
    pub wait_ms: Option<u64>,
    pub timeout_ms: Option<u64>,
    pub detail: bool,
}

pub(crate) fn decode(mut wire: Value) -> Result<Command> {
    let legacy_open = crate::compat::opens_record(&wire);
    let op = validate_request(&mut wire)?;
    match op {
        Op::Guide => Ok(Command::Answer(guide())),
        Op::Schema => Ok(Command::Answer(describe(&wire)?)),
        Op::Run | Op::Check | Op::Write | Op::Restore | Op::Finalize => {
            Ok(Command::Change(Box::new(Mutation::decode(op, wire)?)))
        }
        _ => Query::decode(wire, legacy_open),
    }
}

impl Query {
    fn decode(wire: Value, legacy_open: bool) -> Result<Command> {
        let mut query = Self::deserialize(&wire)?;
        if let Some(kind) = &mut query.kind
            && kind.as_str() != "file"
        {
            *kind = Kind::parse(kind)?.as_str().into();
        }
        if query.review {
            ensure!(query.id.is_some(), "Review needs a specific id");
            ensure!(
                !matches!(query.field.as_deref(), Some("source" | "stderr")),
                "Review supports content, formal and output pages"
            );
        }
        let paged = query.offset.is_some() || query.limit.is_some();
        let files = query.kind.as_deref() == Some("file");
        ensure!(
            !files || matches!(query.op, Op::Search | Op::Library),
            "Use search or library to find source files"
        );
        match query.op {
            Op::Open => {
                query.op = if legacy_open { Op::Read } else { Op::Context };
                if let Some(title) = wire["objective"].as_str() {
                    ensure!(
                        query.root.is_none(),
                        "Choose either an objective or an existing root"
                    );
                    ensure!(!title.trim().is_empty(), "Provide objective");
                    let seed = Draft {
                        title: Some(title.trim().into()),
                        content: wire["content"].as_str().map(str::to_owned),
                        formal: wire["formal"].as_str().map(str::to_owned),
                        modules: Option::deserialize(&wire["modules"])?,
                        ..Draft::default()
                    };
                    return Ok(Command::Open {
                        agent: query.agent.clone().unwrap_or_else(|| "main".into()),
                        seed: Box::new(seed),
                        distinct: wire["distinct"] == true,
                        resume: query,
                    });
                }
                ensure!(
                    ["content", "formal", "modules", "distinct"]
                        .iter()
                        .all(|k| wire.get(k).is_none()),
                    "Provide objective to initialize an investigation"
                );
            }
            Op::Context => {
                ensure!(
                    query.revision.is_none() || query.id.is_some(),
                    "Supply an id with the revision to focus context"
                );
                ensure!(
                    !(paged || query.page_guard.is_some()) || query.id.is_some() && !query.review,
                    "Use id with limit, offset or pageGuard to page dependents outside review"
                );
                ensure!(
                    !matches!(
                        query.context_mode(),
                        ContextMode::Review | ContextMode::Dependents
                    ) || query.kind.is_none() && query.area.is_none() && query.since.is_none(),
                    "Use area, kind and since with a context summary, outside review and dependent pages"
                );
            }
            Op::Read if query.job.is_some() => ensure!(
                query.revision.is_some()
                    && (matches!(query.field.as_deref(), Some("output" | "stderr" | "source"))
                        || query.detail && query.field.is_none() && !paged),
                "Use a job with a revision and detail:true or an output, stderr or source page"
            ),
            Op::Job => {
                ensure!(
                    !paged || query.field.is_some(),
                    "Select output, stderr or source to page a job"
                );
                return Ok(Command::Wait {
                    timeout: if wire["wait"] == true {
                        query.wait_ms
                    } else {
                        Some(0)
                    },
                    query,
                });
            }
            Op::Cancel => {
                return Ok(Command::Cancel {
                    root: query.root,
                    job: query.job.context("Provide job")?,
                });
            }
            Op::Search | Op::Library => {
                let sources = query.search_sources()?;
                return Ok(Command::Search(query, sources));
            }
            _ => {}
        }
        Ok(Command::Query(query))
    }
}
