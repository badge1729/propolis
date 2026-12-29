# Propolis architecture

One project owns a SQLite database, a service and its workers. Each conjecture has an investigation in that project. Agents share versioned records, jobs and handoffs. Their reasoning loops and strategies live outside Propolis.

## Request path

```text
   CLI / JSON Lines / MCP            Windows viewer
             │                          │ read only
             └──────── local service ───┘
                            │
  embedded Rust ──► Workspace::handle
                            │
                   validate and normalize
                     ┌──────┴──────┐
                   query          write
                     │             │
                  project state + store
                            │
                   SQLite + objects
                            ↕
                  Lean and program workers
```

| Boundary | Responsibility |
| --- | --- |
| [Transport](src/transport.rs) | Discover the service, authenticate both peers on loopback, send a request and return its result. Discovery can retry. An edit is sent once. Check history after a lost reply. |
| [Protocol](src/protocol.rs) | Share definitions between validation and discovery. Normalize shortcuts and older spellings before dispatch. |
| [Workspace](src/workspace.rs) | Own state, worker lifetime and shutdown. Route requests to [queries](src/workspace/query.rs), [mutations](src/workspace/write.rs) or [job controls](src/workspace/jobs.rs). |
| [Model](src/model.rs) | Construct and validate revisions, track dependencies and determine current status. |
| [Store](src/store.rs) | Own SQL, indexes, integrity checks, transactions, event history and recovery. |
| [Views](src/views.rs) | Turn the same current records into agent context, search results, graph data and desktop snapshots. |

The CLI creates a missing directory on `open`. The service matches an exact trimmed objective title and creates it only if absent, holding the writer lock through lookup and insertion. Duplicate titles require an explicit root. A name is for discovery. Share the UUID to retain identity across title edits.

The CLI can start one service per project. Embedded clients opt in with `Client::with_autostart`. The endpoint registry is private to the user. A project lock excludes a second writer. Client defaults for `root` and `agent` confer no permissions.

[JSON Lines](src/main.rs) preserves call order. [MCP](src/transport/mcp.rs) exposes a single tool, `propolis_run`. Cancelling an MCP request abandons the wait. Explicit `cancel` addresses the shared job. The [desktop](src/desktop.rs) follows a live service or committed SQLite data through a [read-only connection](src/store/observe.rs). Only the service can report a check as current.

## Persistent model

Agents use eight everyday operations and five kinds. A document holds prose or Lean declarations. A statement names a goal, a proof targets a statement, a program records a computation, and an artifact stores data. The stored role distinguishes observations, reviews, approaches and handoffs.

[Store](src/store.rs) uses `.propolis/workspace.sqlite3` with foreign keys, full synchronous writes and schema versioning. A transaction appends the revision, advances the head, logs its event and queues associated work together. Large serialized records and job payloads (8 KiB and above) are written first, addressed by SHA-256 in `.propolis/objects` and checked on read. A crash before commit can leave an unreferenced object. Memory mode keeps the same objects in a temporary SQLite table.

[Schema 2](src/store/schema.rs) adds indexed dependency edges, a certificate lookup and durable locks on verified objectives. Migration and recovery share one transaction. Startup fails if a required table is missing. Record identity, job metadata and object digests are checked on read. New job metadata also records the result digest to detect mismatched payloads. Older jobs without that digest remain readable.

Creating a record resolves its direct links and their transitive inputs with an indexed query. A note with no links needs no other record bodies. The next local ID comes from the database index. A focused read adds direct proofs when reading a goal. An edit or rerun can invalidate downstream work, so it examines the full investigation. Editorial edits keep the in-memory dependency index intact.

[Reads](src/reading.rs) and context default to 4,096 serialized characters. A text continuation pins the revision and, for output, diagnostics and Lean source, the job. Offsets count Unicode characters in the original field. Use `detail:true` for a complete record. Historical reads never establish a current proof.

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

[Planning](src/plan.rs) resolves the complete input graph in dependency order. [Scheduling](src/workspace/jobs.rs) maintains a FIFO queue for each worker type. Jobs move from queued through worker startup for Lean, then running and finally a terminal state. A finished verifier job can return a draft with goals or errors. Check the record status for the current mathematical result. Submit with `wait:false` to obtain a resumable job reference. A wait timeout only bounds the caller's wait. The job's own `timeoutMs` bounds execution.

A queued request is checked against its input hash before execution. Simultaneous Lean checks share a job only when the request, environment and target version match. Changing a material input withdraws queued jobs in the editing transaction. After commit, the service signals obsolete processes, checks versions again at completion and discards superseded results. An explicit stop cancels work. On crash recovery, unfinished jobs become interrupted. Saved programs never run automatically.

[Experiments](src/experiment.rs) execute Python, JavaScript, shell or Rust with the project as working directory. Standard input is a JSON array containing pinned input text, scope, formal proposition and any result. Output, error text, exit details, language, limits and hashes are recorded. Defaults are 30 seconds and 256 KiB of output. The maxima are seven days and 16 MiB. Lean and experiments use the same [process owner](src/process.rs) for bounded output and descendant cleanup via Windows job objects or Unix process groups. Set `PROPOLIS_PYTHON` to select a particular interpreter.

## Lean checks and export

1. The [Rust planner](src/lean.rs) constructs an independent reference statement from the goal, its fixed definitions and any explicit premises. It assembles a candidate from those inputs plus helper declarations and tactics. Imports, declarations, sections and diagnostics are handled with Lean.
2. The [Lean verifier](lean/Verify.lean) elaborates the reference and candidate, compares the named theorem and referenced declarations, reports goals and gaps, audits local declarations and replays them in the kernel. Allowed axioms are `propext`, `Classical.choice` and `Quot.sound`. The placeholder in the internal reference is excluded from the exported candidate.
3. Interactive and development checks can reuse a running process, imported environments and incremental elaboration. Certification starts a fresh worker and additionally runs the exact assembled module through the selected stock Lean compiler in a separate process. The verification record includes source and target hashes, direction, target, toolchain, environment, axiom list and whether the original problem was addressed.
4. Export requires a current, freshly certified proof. The service verifies the version, environment and source digest. A subsequent successful ordinary check can retain the stronger certificate when version, epoch, environment, theorem, source hash and target hash match. The latest diagnostics remain visible. Inspect the actual statement and assumptions as well as `verification.root`. A certified implication or side theorem is exportable on its own terms.
5. The [environment fingerprint](src/lean/project.rs) covers the worker, toolchain pin, relevant environment variables, local Lean sources, Lake configuration and manifest, and local build metadata. Old sessions cannot confer current proof status. Inspect historical results through jobs and recheck in the new service.

Lean imports, the installed compiler, project code and local programs are trusted. Build project dependencies first. Changes inside dependency checkouts or an in-place compiler replacement require a rebuild and service restart. Certification uses the selected Lean implementation. It supplies neither an independent proof checker nor a guarantee that the formalization captures the intended mathematics. Process limits provide no security sandbox.

## Handoff and retrieval

[Status projection](src/model/projection.rs) combines pinned revisions and job results. [Context](src/views/context.rs) prioritizes area handoffs, open obligations, warnings and focused records. Ordinary calls read just the latest event for the cursor. Use `since` for a bounded preview of changed records or `events` for lossless catch-up. An area filter scopes the preview. The cursor covers the whole investigation.

[Search](src/views/search.rs) ranks matching records, declarations and project Lean sources. Detailed cards are built for the requested page. Graph views filter relations by proof, provenance or research role. The [desktop bridge](src/desktop/bridge.rs) sends the workspace catalog separately from changing snapshots. The renderer builds map links on demand.

The [handoff example](examples/handoff.rs) exercises two service lifetimes, preserved negative evidence, an unfinished proof and fresh certification. [Transport tests](tests/transport.rs) cover simultaneous clients, independent investigation defaults, MCP, restart and recovery.
