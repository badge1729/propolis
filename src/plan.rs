//! Convert a pinned dependency graph into a single reproducible job.
//! Conditional proofs prove an implication. Open premises never become axioms.
use crate::{
    Kind, Record, lean,
    model::Graph,
    store::{InputSize, Store, check_entry_size},
};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

impl Record {
    /// Verification and exact reads share the order of premises and the
    /// scope of negation. The caller selects live or historical claims.
    pub(crate) fn proposition_with<S: AsRef<str>>(
        &self,
        mut formal: impl FnMut(&crate::Link) -> Result<S>,
    ) -> Result<String> {
        let link = self.target().context("Expected a proof")?;
        let mut target = String::new();
        for p in self.refs("requires") {
            let premise = formal(p)?;
            check_entry_size(target.len() + premise.as_ref().len())?;
            target.push_str("(\n");
            target.push_str(premise.as_ref());
            target.push_str("\n) →\n");
        }
        let goal = formal(link)?;
        check_entry_size(target.len() + goal.as_ref().len())?;
        if link.rel == "refutes" {
            target.push_str("¬ (\n");
            target.push_str(goal.as_ref());
            target.push_str("\n)");
        } else {
            target.push_str(goal.as_ref());
        }
        Ok(target)
    }
}

/// The planner constructs a single subject. Only the store and worker see
/// the flattened protocol representation.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Plan<'a> {
    #[serde(flatten)]
    task: Task<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub scratch: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pin: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub palomar: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compare_to: Option<String>,
}

impl<'a> Plan<'a> {
    /// Compare borrowed inputs before serialization. The draft itself may change.
    pub fn matches_proof(&self, prior: &lean::Submission<'_>) -> bool {
        let Task::Lean {
            subject: Subject::Proof { theorem, .. },
            definitions,
            helpers,
            ..
        } = &self.task
        else {
            return false;
        };
        prior.matches_inputs(&theorem.target, &theorem.modules, definitions, helpers)
    }

    pub fn mode(&self) -> Option<lean::Mode> {
        match self.task {
            Task::Lean { mode, .. } => Some(mode),
            Task::Program { .. } => None,
        }
    }

    pub fn scope(&self) -> Option<&str> {
        match self.task {
            Task::Program { scope, .. } if !scope.is_empty() => Some(scope),
            _ => None,
        }
    }

    fn new(task: Task<'a>, timeout_ms: Option<u64>) -> Self {
        Self {
            task,
            timeout_ms,
            scratch: false,
            pin: false,
            palomar: false,
            compare_to: None,
        }
    }
}

#[derive(Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
enum Task<'a> {
    Lean {
        #[serde(flatten)]
        subject: Subject<'a>,
        mode: lean::Mode,
        definitions: Vec<SourcePin>,
        helpers: Vec<SourcePin>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        references: Vec<HelperTarget>,
    },
    Program {
        language: &'a str,
        source: &'a str,
        output_limit: u64,
        inputs: Vec<ProgramInput>,
        #[serde(skip_serializing_if = "str::is_empty")]
        scope: &'a str,
    },
}

#[derive(Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
enum Subject<'a> {
    Statement {
        target: &'a str,
        modules: &'a [String],
        statement_only: bool,
    },
    Proof {
        #[serde(flatten)]
        theorem: lean::Theorem<'a>,
        #[serde(skip_serializing_if = "Option::is_none")]
        objective: Option<&'a str>,
    },
    Declaration {
        source: &'a str,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProgramInput {
    root: String,
    id: String,
    revision: i64,
    version: i64,
    kind: &'static str,
    content: String,
    formal: String,
    scope: String,
    result: Option<crate::store::WorkerResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    witness: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    test_scope: Option<String>,
}

impl ProgramInput {
    /// Execution and historical verification use the same pinned snapshot.
    fn capture(
        db: &Store,
        parent: &Record,
        link: &crate::Link,
        witness: Option<&Value>,
        scope: &str,
    ) -> Result<Self> {
        ensure!(
            parent.version == link.version,
            "Experiment input version mismatch"
        );
        let result = if parent.kind() == Kind::Program {
            let mut job = db.latest_result(parent)?.context("Missing input job")?;
            ensure!(
                job.program_finished(),
                "Experiment {} has no completed result",
                link.id
            );
            Some(job.take_result()?)
        } else {
            None
        };
        Ok(Self {
            root: parent.root.clone(),
            id: parent.id.clone(),
            revision: parent.revision,
            version: parent.version,
            kind: parent.kind().as_str(),
            content: parent.effective_content().to_owned(),
            formal: parent.formal().to_owned(),
            scope: parent.scope.clone(),
            result,
            witness: witness.cloned(),
            test_scope: witness.map(|_| scope.to_owned()),
        })
    }
}

impl crate::store::Job {
    pub(crate) fn validate_program_inputs(
        &self,
        db: &Store,
        record: Option<&Record>,
        inputs: &[Value],
    ) -> Result<()> {
        let scope = self
            .request
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or("");
        ensure!(
            self.scratch == self.pins.is_some()
                && self.scratch == (self.request["scratch"] == true)
                && self.scoped != scope.is_empty()
                && self.timeout_ms == self.request["timeoutMs"].as_u64(),
            "Inconsistent program metadata"
        );
        // Scratch runs have no subject revision. Their ordered pins live on the job.
        let mut pins = record.into_iter().flat_map(|r| r.refs("input")).chain(
            self.pins
                .iter()
                .flatten()
                .map(|p| &p.link)
                .filter(|l| l.rel == "input"),
        );
        for (i, input) in inputs.iter().enumerate() {
            let pin = pins.next().context("Unexpected program input")?;
            let parent = db.record(&self.root, &pin.id, pin.revision)?;
            let witness = input.get("witness").filter(|_| i == 0);
            let expected = ProgramInput::capture(db, &parent, pin, witness, scope)?;
            ensure!(
                (witness.is_none() || parent.is_goal() && !scope.is_empty())
                    && *input == serde_json::to_value(expected)?,
                "Program input differs from {} revision {}",
                pin.id,
                pin.revision
            );
        }
        ensure!(pins.next().is_none(), "Missing program input");
        Ok(())
    }
}

#[derive(Serialize, serde::Deserialize)]
pub(crate) struct HelperTarget {
    pub id: String,
    pub name: String,
    target: String,
    challenge: String,
}

#[derive(Serialize)]
struct SourcePin {
    root: String,
    id: String,
    revision: i64,
    version: i64,
    content: String,
}

impl PartialEq<SourcePin> for lean::Dependency<'_> {
    fn eq(&self, pin: &SourcePin) -> bool {
        self.id == pin.id
            && self.root == Some(pin.root.as_str())
            && i64::try_from(self.revision).ok() == Some(pin.revision)
            && self.version.and_then(|v| i64::try_from(v).ok()) == Some(pin.version)
            && self.content == pin.content
    }
}

impl Record {
    // Rebuild only the submitted closure. A later editorial revision may have
    // supplied a helper, provided it still has the version pinned by its user.
    pub(crate) fn validate_submission(
        &self,
        db: &Store,
        input: &lean::Submission<'_>,
        mode: lean::Mode,
    ) -> Result<()> {
        let mut revisions = HashMap::new();
        for pin in input.definitions.iter().chain(&input.helpers) {
            ensure!(
                pin.root.is_none_or(|root| root == self.root)
                    && revisions
                        .insert(pin.id, i64::try_from(pin.revision)?)
                        .is_none(),
                "Invalid submitted dependency {}",
                pin.id
            );
        }
        let mut records = Vec::new();
        let mut seen = HashSet::new();
        // Collect owned records iteratively, including the statements that
        // constrain helpers. Frozen inputs are loaded by the planner itself.
        let mut links: Vec<_> = self.live_inputs().cloned().collect();
        while let Some(link) = links.pop() {
            if !seen.insert(link.id.clone()) {
                continue;
            }
            let revision = revisions
                .get(link.id.as_str())
                .copied()
                .unwrap_or(link.revision);
            let record = db.record(&self.root, &link.id, revision)?;
            ensure!(
                record.version == link.version,
                "Wrong input version for {}",
                link.id
            );
            links.extend(record.live_inputs().cloned());
            records.push(record);
        }
        let graph = Graph::new(records);
        let plan = graph.plan(db, self, None, mode)?;
        let Task::Lean {
            subject,
            definitions,
            helpers,
            ..
        } = plan.task
        else {
            anyhow::bail!("Expected a Lean submission")
        };
        let matches = |saved: &[lean::Dependency<'_>], expected: &[SourcePin]| {
            saved.len() == expected.len()
                && saved.iter().zip(expected).all(|(a, b)| {
                    a.id == b.id
                        && i64::try_from(a.revision) == Ok(b.revision)
                        && a.version.is_none_or(|v| i64::try_from(v) == Ok(b.version))
                        && a.content == b.content
                })
        };
        ensure!(
            matches(&input.definitions, &definitions) && matches(&input.helpers, &helpers),
            "Submitted Lean dependencies differ from the saved revision"
        );
        let same = match subject {
            Subject::Proof { theorem, objective } => {
                !input.statement_only
                    && input.source.is_none()
                    && input.name == Some(theorem.name.as_str())
                    && input.objective == objective
                    && input.draft == Some(theorem.draft)
                    && input.target == Some(theorem.target.as_str())
                    && input.modules == theorem.modules
            }
            Subject::Statement {
                target, modules, ..
            } => {
                input.statement_only
                    && input.target == Some(target)
                    && input.modules == modules
                    && input.source.is_none()
            }
            Subject::Declaration { source } => {
                input.source == Some(source) && input.target.is_none() && !input.statement_only
            }
        };
        ensure!(
            same && !input.scratch && input.mode == Some(mode),
            "Lean submission differs from {} revision {}",
            self.id,
            self.revision
        );
        Ok(())
    }
}

impl Graph {
    pub(crate) fn proposition(&self, r: &Record) -> Result<String> {
        r.proposition_with(|p| Ok(self.current_input(p)?.formal()))
    }
    fn statement<'a>(&self, r: &'a Record) -> Result<lean::Theorem<'a>> {
        let target = self.proposition(r)?;
        let goal = self.current_input(r.target().context("Expected a proof")?)?;
        let mut modules = goal.modules().to_vec();
        for p in r.refs("requires") {
            for module in self.current_input(p)?.modules() {
                if !modules.contains(module) {
                    modules.push(module.clone())
                }
            }
        }
        Ok(lean::Theorem {
            target,
            modules,
            draft: &r.content,
            name: r.lean_name(),
        })
    }
    // Only a linear extension preserves the exact provider prefix. Never
    // borrow a sibling's imports or definitions to validate a helper.
    fn predecessor<'a>(&'a self, proof: &Record) -> Option<&'a Record> {
        let mut uses = proof.refs("uses");
        let parent = self.current_input(uses.next()?).ok()?;
        if uses.next().is_some()
            || parent.kind() != Kind::Proof
            || parent.objective_target().is_some()
            || proof.objective_target().is_some()
            || self.stale.contains(&proof.id)
        {
            return None;
        }
        for claim in proof
            .links
            .iter()
            .chain(&parent.links)
            .filter(|l| l.is_claim())
        {
            if self
                .current_input(claim)
                .ok()?
                .refs("uses")
                .next()
                .is_some()
            {
                return None;
            }
        }
        (self.statement(parent).ok()?.modules == self.statement(proof).ok()?.modules)
            .then_some(parent)
    }

    pub(crate) fn replay_groups(&self) -> Vec<Vec<&Record>> {
        let proofs = || self.records.iter().filter(|r| r.kind() == Kind::Proof);
        let providers: HashSet<_> = proofs()
            .filter_map(|r| self.predecessor(r).map(|p| &p.id))
            .collect();
        let mut seen = HashSet::new();
        let mut groups = vec![];
        // Start at leaves. A shared ancestor is reported exactly once. Include
        // a final sweep so even malformed cycles reach the normal validator.
        for leaf in proofs()
            .filter(|p| !providers.contains(&p.id))
            .chain(proofs())
        {
            let mut path = vec![];
            let mut next = Some(leaf);
            while let Some(node) = next {
                if !seen.insert(&node.id) {
                    break;
                }
                path.push(node);
                next = self.predecessor(node);
            }
            if !path.is_empty() {
                path.reverse();
                groups.push(path);
            }
        }
        groups
    }

    fn references(&self, chain: &[&Record], size: &mut InputSize) -> Result<Vec<HelperTarget>> {
        let mut refs = Vec::with_capacity(chain.len());
        for proof in chain {
            let mut theorem = self.statement(self.current(&proof.id)?)?;
            theorem.draft = "sorry";
            let challenge = theorem.source()?;
            size.push(
                &mut refs,
                HelperTarget {
                    id: proof.id.clone(),
                    name: theorem.name,
                    target: theorem.target,
                    challenge,
                },
            )?;
        }
        Ok(refs)
    }

    fn donors(
        &self,
        db: &Store,
        r: &Record,
        visited: &mut HashMap<String, i64>,
        size: &mut InputSize,
        out: &mut Vec<SourcePin>,
    ) -> Result<()> {
        // Visit each declaration after its ordered inputs. Keep the current
        // path separate from completed nodes so diamonds share a declaration
        // and cycles are rejected without a recursion limit.
        let mut active = HashSet::new();
        let mut stack = vec![(Cow::Borrowed(r), false, 0)];
        while let Some((node, pinned, next)) = stack.last_mut() {
            if *next == 0 {
                if let Some(version) = visited.get(&node.id) {
                    ensure!(
                        *version == node.version,
                        "Conflicting versions of {} in Lean inputs ({version} and {})",
                        node.id,
                        node.version
                    );
                    stack.pop();
                    continue;
                }
                ensure!(
                    active.insert(node.id.clone()),
                    "Circular Lean dependency involving {}",
                    node.id
                );
            }
            if let Some(link) = node.links.get(*next) {
                *next += 1;
                if link.rel == "uses" || link.is_claim() {
                    // An objective owns its entire frozen definition chain.
                    let frozen = *pinned || node.frozen_input(link);
                    let input = if frozen {
                        Cow::Owned(link.frozen_definition(db, &node.root)?)
                    } else {
                        Cow::Borrowed(self.current_input(link)?)
                    };
                    stack.push((input, frozen, 0));
                }
                continue;
            }
            active.remove(&node.id);
            visited.insert(node.id.clone(), node.version);
            if !node.is_goal() {
                let source = match node.kind() {
                    Kind::Definition => node.content.clone(),
                    Kind::Proof => self.statement(node)?.source()?,
                    _ => anyhow::bail!("Non-Lean dependency {}", node.id),
                };
                size.push(
                    out,
                    SourcePin {
                        root: node.root.clone(),
                        id: node.id.clone(),
                        revision: node.revision,
                        version: node.version,
                        content: source,
                    },
                )?;
            }
            stack.pop();
        }
        Ok(())
    }

    pub fn program<'a>(
        &self,
        db: &Store,
        r: &'a Record,
        timeout_ms: Option<u64>,
        output_limit: u64,
    ) -> Result<Plan<'a>> {
        let crate::Body::Program { language, witness } = &r.body else {
            anyhow::bail!("Only a program can run");
        };
        let mut inputs = Vec::new();
        let mut size = InputSize::default();
        for link in r.refs("input") {
            // Only read the pinned parent and its result. No other proof,
            // job or graph projection participates in program input.
            let head = self.current_input(link)?;
            let snapshot;
            let parent = if head.revision == link.revision {
                head
            } else {
                snapshot = db.record(&r.root, &link.id, link.revision)?;
                &snapshot
            };
            let witness = witness.as_ref().filter(|_| inputs.is_empty());
            size.push(
                &mut inputs,
                ProgramInput::capture(db, parent, link, witness, &r.scope)?,
            )?;
        }
        Ok(Plan::new(
            Task::Program {
                language,
                source: &r.content,
                output_limit,
                inputs,
                scope: &r.scope,
            },
            Some(timeout_ms.unwrap_or(crate::experiment::DEFAULT_TIME)),
        ))
    }

    pub fn plan<'a>(
        &self,
        db: &Store,
        r: &'a Record,
        timeout_ms: Option<u64>,
        mode: lean::Mode,
    ) -> Result<Plan<'a>> {
        self.plan_with_references(db, r, timeout_ms, mode, &[])
    }

    pub(crate) fn plan_with_references<'a>(
        &self,
        db: &Store,
        r: &'a Record,
        timeout_ms: Option<u64>,
        mode: lean::Mode,
        chain: &[&Record],
    ) -> Result<Plan<'a>> {
        let mut visited = HashMap::new();
        let mut size = InputSize::default();
        let mut include = |record: &Record, sources: &mut Vec<SourcePin>| {
            self.donors(db, record, &mut visited, &mut size, sources)
        };
        let mut defs = vec![];
        let mut helpers = vec![];
        use crate::Body;
        let subject = match &r.body {
            Body::Statement(goal) | Body::Problem(goal) => {
                ensure!(
                    !goal.formal.trim().is_empty(),
                    "Set a formal proposition on {} first",
                    r.id
                );
                include(r, &mut defs)?;
                Subject::Statement {
                    target: &goal.formal,
                    modules: &goal.modules,
                    statement_only: true,
                }
            }
            Body::Proof { .. } => {
                for l in r.links.iter().filter(|l| l.is_claim()) {
                    include(self.current_input(l)?, &mut defs)?;
                }
                Subject::Proof {
                    theorem: self.statement(r)?,
                    objective: r.objective_target().map(|l| l.rel.as_str()),
                }
            }
            Body::Definition { .. } => Subject::Declaration { source: &r.content },
            Body::Document | Body::Argument | Body::Program { .. } => {
                anyhow::bail!("Check a statement, proof or Lean document")
            }
        };
        if !r.is_goal() {
            for l in r.refs("uses") {
                include(self.current_input(l)?, &mut helpers)?;
            }
        }
        Ok(Plan::new(
            Task::Lean {
                subject,
                mode,
                definitions: defs,
                helpers,
                references: self.references(chain, &mut size)?,
            },
            timeout_ms,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Link;

    fn record(id: &str, kind: &str) -> Record {
        Record {
            id: id.into(),
            body: crate::Body::from(crate::Kind::from(kind)),
            root: "root".into(),
            revision: 1,
            version: 1,
            ..Record::default()
        }
    }

    fn pin(parent: &Record, rel: &str) -> Link {
        Link {
            id: parent.id.clone(),
            rel: rel.into(),
            revision: parent.revision,
            version: parent.version,
        }
    }

    #[test]
    fn groups_preserve_scope_and_separate_root_certificates() {
        let mut a = record("@1", "statement");
        a.statement_mut().formal = "True".into();
        let mut b = a.clone();
        b.id = "@2".into();
        b.statement_mut().modules.push("Lean".into());
        let mut root = record("root", "problem");
        root.statement_mut().formal = "True".into();
        let proof = |id: &str, goal: &Record, uses: &[&Record]| {
            let mut p = record(id, "proof");
            p.links.push(pin(goal, "proves"));
            p.links.extend(uses.iter().map(|r| pin(r, "uses")));
            p
        };
        let first = proof("a", &a, &[]);
        let second = proof("b", &a, &[&first]);
        let branch = proof("c", &a, &[&first]);
        let join = proof("d", &a, &[&second, &branch]);
        let other = proof("e", &b, &[&join]);
        let answer = proof("f", &root, &[&join]);
        let graph = Graph::new(vec![root, a, b, first, second, branch, join, other, answer]);
        let groups = graph.replay_groups();
        assert_eq!(groups.iter().flatten().count(), 6);
        assert_eq!(groups.len(), 5);
        for id in ["d", "e", "f"] {
            assert!(groups.iter().any(|g| g.len() == 1 && g[0].id == id));
        }
    }

    #[test]
    fn deep_shared_helpers_are_emitted_once_in_dependency_order() -> Result<()> {
        let db = Store::open(std::path::Path::new("."), true)?;
        let mut claim = record("@1", "statement");
        claim.statement_mut().formal = "True".into();
        let mut nodes = vec![claim];
        for i in 2..=2050 {
            let mut proof = record(&format!("@{i}"), "proof");
            proof.links.push(pin(&nodes[0], "proves"));
            proof.content = if i == 2 {
                "trivial".into()
            } else {
                proof.links.push(pin(&nodes[i - 2], "uses"));
                format!("exact Propolis_p{}", i - 1)
            };
            nodes.push(proof);
        }
        let mut last = nodes.pop().unwrap();
        last.links.push(pin(&nodes[1], "uses"));
        let graph = Graph::new(nodes);
        let groups = graph.replay_groups();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].len(), 2048);
        assert_eq!(groups[0][0].id, "@2");
        let plan = graph.plan(&db, &last, None, lean::Mode::Check)?;
        let plan = json!(plan);
        assert!(plan.get("timeoutMs").is_none());
        let timed = graph.plan(&db, &last, Some(50), lean::Mode::Check)?;
        assert_eq!(timed.timeout_ms, Some(50));
        let mut prior: lean::Submission<'_> = serde::Deserialize::deserialize(&plan)?;
        assert!(timed.matches_proof(&prior));
        prior.helpers[2047].revision += 1;
        assert!(!timed.matches_proof(&prior));
        let helpers = plan["helpers"].as_array().unwrap();
        assert_eq!(helpers.len(), 2048);
        for (index, helper) in helpers.iter().enumerate() {
            assert_eq!(helper["id"], format!("@{}", index + 2));
        }
        // Even a malformed historical graph must terminate.
        let mut nodes = graph.records;
        nodes[1].links.push(pin(&last, "uses"));
        nodes.push(last.clone());
        let broken = Graph::new(nodes);
        let err = broken
            .plan(&db, &last, None, lean::Mode::Check)
            .err()
            .context("Expected cycle")?;
        assert!(err.to_string().contains("Circular Lean dependency"));
        Ok(())
    }

    #[test]
    fn fixed_statement_keeps_transitive_definitions_and_rejects_mixed_versions() -> Result<()> {
        let db = Store::open(std::path::Path::new("."), true)?;
        let mut base = record("@1", "definition");
        base.content = "def a := 1".into();
        let mut derived = record("@2", "definition");
        derived.content = "def b := a".into();
        derived.links.push(pin(&base, "uses"));
        let mut objective = record("root", "problem");
        objective.statement_mut().formal = "b = 1".into();
        objective.statement_mut().modules.push("Std".into());
        objective.links.push(pin(&derived, "uses"));
        for input in [&base, &derived, &objective] {
            db.append(input, "create")?;
        }
        base.revision = 2;
        base.version = 2;
        base.content = "def a := 2".into();
        db.append(&base, "edit")?;
        let graph = Graph::new(db.heads("root")?);
        let plan = |r: &Record| {
            graph
                .plan(&db, r, None, lean::Mode::Check)
                .map(|p| json!(p))
        };
        let spec = plan(&objective)?;
        assert_eq!(spec["statementOnly"], true);
        assert_eq!(spec["modules"], json!(["Std"]));
        assert_eq!(spec["target"], "b = 1");
        assert_eq!(spec["definitions"][0]["content"], "def a := 1");
        assert_eq!(spec["definitions"][1]["content"], "def b := a");
        assert_eq!(spec["helpers"], json!([]));

        let validate = |value: &Value| {
            objective.validate_submission(
                &db,
                &serde::Deserialize::deserialize(value)?,
                lean::Mode::Check,
            )
        };
        validate(&spec)?;
        let mut changed = spec.clone();
        changed["definitions"][0]["content"] = json!(base.content);
        assert!(validate(&changed).is_err());
        changed["definitions"][0]["revision"] = json!(base.revision);
        assert!(validate(&changed).is_err());

        let mut proof = record("@3", "proof");
        proof.links.push(pin(&objective, "proves"));
        assert_eq!(plan(&proof)?["definitions"], spec["definitions"]);
        assert_eq!(plan(&proof)?["objective"], "proves");
        proof.links[0].rel = "refutes".into();
        assert_eq!(plan(&proof)?["objective"], "refutes");
        proof.links.push(pin(&base, "uses"));
        assert!(
            plan(&proof)
                .unwrap_err()
                .to_string()
                .contains("Conflicting versions")
        );
        Ok(())
    }
}
