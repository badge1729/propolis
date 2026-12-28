# Propolis architecture

One trusted local project is the unit of persistence, scheduling and discovery. Investigations live inside that project. An agent may leave at any time. Its drafts, decisions, evidence, proof inputs and unresolved obligations remain available to whoever takes over.

## Process boundaries

```text
  JSONL agent      MCP stdio       CLI request       Windows monitor
       |               |                |              | read only
       +---------------+----------------+--------------+
                        project service
                               |
                validate and resolve the root
                               |
          +--------------------+---------------------+
          |                    |                     |
   revisions and links    job scheduler       read projections
          |               /           \        and event cursors
          |          Lean worker    two experiment workers
          |               |               |
          +--------- SQLite in WAL mode --+
                               |
                    SHA-256 object storage
```

[main.rs](src/main.rs) starts thin clients. The CLI uses [transport](src/transport.rs) to discover or start the per-project service on loopback. Embedded clients connect to an existing service by default. To allow automatic startup, supply the Propolis executable to `Client::with_autostart`. The endpoint and client/server capabilities live in a private user registry outside the project. The server takes an exclusive project writer lock. Concurrent clients share the same state. Discovery can be retried. Submitted edits are never automatically resent. A lost reply calls for reading history before retrying. Agent names provide attribution only. Everyone with access to the service has the same privileges.

The service and the [Rust library](src/lib.rs) share [Workspace::handle](src/workspace.rs). The [protocol](src/protocol.rs) validates a request against the same operation definitions that agents can inspect with `schema`. A typed operation selects the [query](src/workspace/query.rs) or [mutation](src/workspace/write.rs) path. Database access is serialized. Project scans, job waits and external processes run outside the write transaction. A condition variable wakes event readers, job waiters and workers. The MCP adapter exposes one [request schema](src/protocol.rs) through [propolis_run](src/transport/mcp.rs). Cancelling an MCP call releases the caller's wait. Explicit `cancel` addresses a shared job.

The [desktop adapter](src/desktop.rs) sends catalog entries and snapshots to the [WinForms host](src/desktop/Propolis.cs) and [renderer](src/ui/). The host can select known investigations and pause the display. It cannot submit arbitrary workspace commands. The viewer prefers a reachable project service. For isolated agents and saved projects a [read-only SQLite connection](src/store/observe.rs) follows the same event sequence and renders only committed data, including updates in the write-ahead log. The observer skips writer startup, migrations, recovery and verification. Only a matching service epoch and environment can attest to a current Lean check.

## Persistent model

[The agent interface](src/protocol.rs) exposes eight everyday operations and five kinds. A document holds prose or Lean declarations. A statement represents a goal, a proof targets a statement, a program records computation, and an artifact stores data. Prose documents may change role, become a formal statement, or develop into a proof. The stored role names still drive the original desktop and legacy importer. Requests normalize into the same versioned mutation path. An inline program or proof and its job commit together. The first such request can initialize its investigation atomically.

[Store](src/store.rs) uses `.propolis/workspace.sqlite3` with foreign keys, full synchronous writes and schema versioning. A transaction appends the revision, advances the head, logs its event and queues associated work together. Large serialized records and job payloads (8 KiB and above) are written first, addressed by SHA-256 in `.propolis/objects` and checked on read. A crash before commit can leave an unreferenced object. Memory mode keeps the same objects in a temporary SQLite table.

[Schema 2](src/store/schema.rs) adds indexed dependency edges, a certificate lookup and durable locks on verified objectives. Migration and recovery share one transaction. Startup fails if a required table is missing. Record identity, job metadata and object digests are checked on read. New job metadata also records the result digest to detect mismatched payloads. Older jobs without that digest remain readable.

[Focused reads](src/workspace/query.rs) follow only relevant dependencies. Reading a note skips the compiler fingerprint and unrelated job results. [Responses](src/reading.rs) default to 4,096 serialized characters for a record. Continuations pin the revision and, for output, stderr and Lean source, the job that supplied the text. Historical source has no current proof authority. Full reads use `detail:true`.

| Data | Identity and meaning |
| --- | --- |
| Investigation | A UUID which is also the original problem record ID |
| Record | A root-scoped ID, normally `@1`, `@2`, etc. A document can evolve without losing its identity or history. |
| Revision | An immutable snapshot including the author, timestamp, title, text, formal fields and links. A restore appends a new revision. |
| Version | The revision that last changed the material inputs. Editorial changes preserve this number. |
| Link | A relation, target ID, target revision and material version. Omitting a link revision selects the current head at commit. |
| Job | A UUID, immutable input and hash, subject revision and version, execution metadata and result |
| Event | An increasing sequence number within the database, filtered by investigation |

An edit or execution of saved work must supply the current revision. Two clients attempting to edit the same head cannot both commit. Requests with `addLinks` and `removeLinks` preserve other pins. A request with `links` replaces the entire list. Existing link snapshots round-trip. The [model](src/model.rs) tracks staleness. [Revision construction](src/model/edit.rs) and [validation](src/model/validation.rs) check target types, missing records, changed inputs, repeated links and cycles. Links stay inside an investigation. Library hits from other investigations require new local work before use.

## Mathematics and evidence

A problem can begin as an informal question. Its proposition is an editable draft. Checking a statement asks Lean to validate a term of type Prop and records that result separately from its truth. Successful validation with `pin:true` or a checked unconditional proof or refutation locks the objective and its inputs in the same transaction as the result. A typo or unsuccessful check cannot lock the goal. Separate statements represent intermediate claims, generalizations and alternatives. Many proof attempts may address the same statement. Only Lean-checked proofs contribute to a goal's current verdict.

| Relation | Effect |
| --- | --- |
| `proves`, `refutes` | Target a proposition or its negation |
| `requires` | Add a premise to the checked implication. Unresolved premises cannot close the target. |
| `uses` | Include local declarations or another proof's source in the check |
| `input` | Pin material evidence for research or computation. An experiment must finish successfully first. |
| `inspired_by`, `evidence`, `cites` | Retain research origins for inspection |
| `reviews`, `supports`, `contradicts`, `addresses`, `blocks`, `extends`, `related` | Express judgments, obstacles and other research connections |

The first four rows form a directed acyclic dependency graph. Changes to material inputs withdraw current consumers transitively. The other links can form cycles. A title change or an edit to a motivating experiment leaves an independent proof intact. A new execution of the same experiment advances its version because its output may differ. Explicitly changing an input revision also advances the program version since that revision is part of stdin.

The original formal objective always reads the exact definition revisions it references, including transitive definitions. Editing the working copies cannot change the meaning of that objective or prevent its replay. Mixing two versions of the same definition in one proof fails closed. An unpinned draft can adopt new inputs through an explicit edit. Once pinned, use a separate statement for a variation.

A review is an opinion. A failed approach, a finite counterexample search and a scoped observation can inform the next attempt. A checked refutation establishes the negation of its exact target. A proof of a side statement leaves the original objective open. Opposing verified conclusions would surface as a conflict. A conditional result remains conditional until `discharge` builds a new proof from positive proofs of its premises and Lean checks the application.

## Jobs and recovery

[Planning](src/plan.rs) resolves the complete input graph in dependency order. [Scheduling](src/jobs.rs) maintains a FIFO queue for each worker type. Jobs move from queued through worker startup for Lean, then running and finally a terminal state. A finished verifier job can return a draft with goals or errors. Check the record status for the current mathematical result. Submit with `wait:false` to obtain a resumable job reference. A wait timeout only bounds the caller's wait. The job's own `timeoutMs` bounds execution.

A queued request is checked against its input hash before execution. Simultaneous Lean checks share a job only when the request, environment and target version match. Changing a material input withdraws queued jobs in the editing transaction. After commit, the service signals obsolete processes, checks versions again at completion and discards superseded results. An explicit stop cancels work. On crash recovery, unfinished jobs become interrupted. Saved programs never run automatically.

[Experiments](src/experiment.rs) execute Python, JavaScript, shell or Rust with the project as working directory. Standard input is a JSON array containing pinned input text, scope, formal proposition and any result. Output, error text, exit details, language, limits and hashes are recorded. Defaults are 30 seconds and 256 KiB of output. The maxima are seven days and 16 MiB. Cancellation uses Windows job objects or Unix process groups. Set `PROPOLIS_PYTHON` to select a particular interpreter.

## Lean checks and export

1. The [Rust planner](src/lean.rs) constructs an independent reference statement from the goal, its fixed definitions and any explicit premises. It assembles a candidate from those inputs plus helper declarations and tactics. Imports, declarations, sections and diagnostics are handled with Lean.
2. The [Lean verifier](lean/Verify.lean) elaborates the reference and candidate, compares the named theorem and referenced declarations, reports goals and gaps, audits local declarations and replays them in the kernel. Allowed axioms are `propext`, `Classical.choice` and `Quot.sound`. The placeholder in the internal reference is excluded from the exported candidate.
3. Interactive and development checks can reuse a running process, imported environments and incremental elaboration. Certification starts a fresh worker and additionally runs the exact assembled module through the selected stock Lean compiler in a separate process. The verification record includes source and target hashes, direction, target, toolchain, environment, axiom list and whether the original problem was addressed.
4. Export requires a current, freshly certified proof. The service verifies the version, environment and source digest. A subsequent successful ordinary check can retain the stronger certificate when version, epoch, environment, theorem, source hash and target hash match. The latest diagnostics remain visible. Inspect the actual statement and assumptions as well as `verification.root`. A certified implication or side theorem is exportable on its own terms.
5. The [environment fingerprint](src/lean/project.rs) covers the worker, toolchain pin, relevant environment variables, local Lean sources, Lake configuration and manifest, and local build metadata. Old sessions cannot confer current proof status. Inspect historical results through jobs and recheck in the new service.

Lean imports, the installed compiler, project code and local programs are trusted. Build project dependencies first. Changes inside dependency checkouts or an in-place compiler replacement require a rebuild and service restart. Certification uses the selected Lean implementation. It supplies neither an independent proof checker nor a guarantee that the formalization captures the intended mathematics. Process limits provide no security sandbox.

## Handoff and retrieval

[Status projection](src/model/projection.rs) derives current state from record heads, pinned versions and job history. The [views](src/views.rs) share this projection. Context defaults to 8,192 serialized characters, with an allowed range of 1,024 to 131,072. The selected goal, nearby obligations, alternatives, handoffs, negative findings and recent changes compete for this budget. The event preview is bounded. Use `events` and its cursor for lossless catch-up. Search ranks literal text, declarations and project Lean source matches. Hidden directories, generated files, links and oversized sources are skipped. Graph views filter relations by proof, provenance or research role.

Agent orchestration and mathematical strategy belong to clients. The [handoff exercise](examples/handoff.rs) is a deterministic regression scenario with two service lifetimes, a preserved counterexample, an unfinished proof and fresh certification. Transport tests cover simultaneous clients, MCP, restart and recovery. The [legacy reader](src/legacy.rs) reconstructs original notebooks and area logs without inheriting their verification authority.
