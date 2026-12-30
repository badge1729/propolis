# Propolis architecture

One local executable serves a project. Each investigation has a root statement and an immutable history. The host agent chooses a strategy, delegates work and judges the mathematics. Propolis remembers the exact inputs, executes trusted work on request and reports what was checked.

```text
CLI · JSON Lines · MCP                    Windows viewer
         │                                  │ read only
         ▼                                  ▼
   protocol → workspace ──────────────→ projections
                 │                          ▲
                 ├─ revision + input pins ──┤
                 └─ job + receipt ──────────┘
                        │
               Lean or local program
```

## One request boundary

The [protocol](src/protocol.rs) normalizes [legacy requests](src/compat.rs) and checks the [public schema](src/protocol/schema.rs). The [decoder](src/protocol/command.rs) separates queries from [changes](src/protocol/change.rs), resolves shortcut references and rejects conflicting options before opening a transaction. [Workspace](src/workspace.rs) owns the writer, workers and shutdown. JSON Lines preserves request order. [MCP](src/transport/mcp.rs) exposes the same commands through one tool.

| Operation | Responsibility |
| --- | --- |
| `open` | Select by root or join by exact trimmed title. Lookup and creation share the writer lock. Conflicting seed data or ambiguous names require an explicit choice. |
| `context` | Resume, focus on an ID, or prepare an independent review. |
| `search` | Rank local evidence and source declarations. `library` expands to other investigations. |
| `read` | Fetch an exact revision, field or result page. |
| `write` | Create, or update with the current ID and revision. |
| `run` | Execute a program with pinned inputs. |
| `check` | Validate a statement, check a proof or certify it for export. |
| `finalize` | Certify a proof or refutation of the original conjecture and publish the Lean file and receipt. |

Other requests expose history, restore, graph views, jobs, events, export and discovery. See [operations](docs/operations.md).

The [local transport](src/transport/channel.rs) uses owner-only named pipes on Windows and Unix domain sockets on Linux and macOS. The [private session directory](docs/operations.md#share-a-project-service) holds the generation and lease. Each connection carries one length-prefixed request and one bounded reply. Only complete frames reach the workspace. A disconnect cancels waiting for a reply. Clients never automatically resend an edit. The operating system releases the service lease after a crash. A project lock keeps one service in charge of writes and jobs across all session directories. A shared file lock on the executable protects each owner for its lifetime, including across separate session directories. Installation changes require the exclusive lock. Only the CLI and clients that opt in to automatic startup launch a service. The viewer can also read a stopped project without acquiring the writer lock.

The [project index](src/transport/catalog.rs) merges independent owner registrations with a disposable history of projects started or joined by this installation. The CLI and viewer use the same inventory to check leases and read committed summaries without extending the idle timer. The viewer can reuse inactive picker labels for up to 30 seconds. Live leases and selected frames are always checked independently. Desktop reads carry the displayed project, investigation, frame generation and revision. A delayed result cannot follow a switch to a different investigation. Automatic launch reserves one viewer before spawning and completes on readiness. A failed attempt can retry after a minute.

Installers can create or reuse an executable. The [updater](src/setup/update.rs) owns replacement and rollback. A shared startup lock excludes activation. The updater checks registered services and each automatic owner rechecks for active work before retiring. A pending receipt records both executable digests before the switch so an interrupted activation can recover on the next update.

## One revision model

A [record](src/model.rs) is a **document**, **statement**, **definition**, **proof** or **program**. The root is a statement. A prose argument is a document with a conclusion. Older editorial labels load as documents. An area is an optional label, and an author is provenance. Any agent with access to the project can contribute.

[Work areas](src/model/area.rs) use a spaced slash to separate topics. New records can inherit the common branch of their inputs. Queries and the desktop derive the hierarchy from the labels on current records. There are no folder records to synchronize. Changing a label leaves proof dependencies and checks intact.

- A **revision** identifies the exact saved text and metadata. Editing requires the current revision. Restoring creates a new revision.
- The **version** advances on material changes. A title supplies the claim whenever it is the only text. A generated title follows its body and an authored title survives edits. Whitespace alone is never a formal claim. Changing a program's input revision changes its stdin. Rerunning a saved program can change its output. Both invalidate consumers.
- A **link** pins the target ID, revision and version within one investigation. Reusable references carry the root UUID across the protocol boundary. `proves` and `refutes` give a direction. `requires` records a premise. [Record edits](src/model/edit.rs) resolve `uses` on prose to an `input` evidence link before matching pins. Lean retains `uses` for declarations and helper proofs. Programs get ordered `input` links from `inputs`. These dependencies must be acyclic. `related` is navigational and can form cycles.

[Validation](src/model/validation.rs) checks link types and cycles. Material shortcuts accept exact revision pins. An ID alone is valid only on the first material version. Changes propagate staleness transitively. A formal root freezes its definition chain at the recorded revisions. Revision 1 preserves the original question. After any replacement of a formal target, both queue admission and export require [explicit acceptance](src/store/objective.rs) of the replacement. A pinned statement check or unconditional root proof also seals the elaborated target and its reachable declarations. Publication compares this identity even across restarts. An older seal without this evidence requires explicit review and pinning.

## Persistence and reads

[SQLite](src/store.rs) stores revisions, heads, dependencies, events, jobs and large content-addressed values in `.propolis/workspace.sqlite3`. Each payload commits or rolls back with its reference. The first writer upgrades to [schema 5](src/store/schema.rs) in a transaction. It normalizes old links, rechecks historical dependencies and appends corrections to ambiguous heads without rewriting history. Observers can read schemas 2 through 5. Older projects can still reference immutable files under `.propolis/objects`. Include those files in [backups](docs/operations.md#back-up-and-upgrade).

A [write](src/workspace/write.rs) and its optional job commit together. A label edit reads the subject, its inputs and any proofs needed for its verdict. A material edit also follows affected consumers and the prerequisites of new or restored links. Exact records drive planning, verification and export.

[Queries](src/workspace/query.rs) use one read transaction per persistent view. [Area queries](src/store/projection.rs) include dependencies across area boundaries. [Discovery](src/store/catalog.rs) uses bounded summaries. An indexed title lookup checks for ambiguity before loading a single body. File-only search skips workspace records. Historical reads load the requested revision directly. Immediate and deferred jobs share a [paged reader](src/reading.rs) for saved and scratch results. Each response identifies the submitted revision and job. Continuations preserve the exact result, field and requested page.

[Projection](src/model/projection.rs) derives staleness, verification and proof status once for the selected records. A submitted receipt belongs only to its exact revision. [Context](src/views/context.rs), [search](src/views/search.rs), the graph and [desktop](src/views/snapshot.rs) use the same [row](src/views/row.rs) and dependency resolution. Independent review includes premises and complete current results while omitting prior verdicts. The [generated tests](tests/invariants.rs) compare these views against a separate history of edits, restores and accepted inputs.

## Execution and evidence

[Workers](src/workspace/jobs.rs) run outside the writer lock. Each project has one Lean lane and two program workers. The [job store](src/store/jobs.rs) validates identity, legal transitions and the lane’s allowed outcomes against the durable submission. Lean jobs go through startup before running. A material edit withdraws affected jobs in its transaction and signals running processes after commit. Crash recovery marks unfinished jobs interrupted. A client that stops waiting can resume by job ID.

Scratch work follows the same queue and leaves a job receipt. It never creates a head, seals a goal or contributes a verdict. Diagnostic comparison requires a matching target, direction, premises, definitions, imports and Lean environment. A missing diagnostic can reflect a parse failure. Only a successful check establishes a proof.

A witness is a scoped JSON value on a program. The first input is the tested statement. Replay creates a new record, pins the specified current revision of that same statement and validates the remaining inputs. The original evidence stays intact. A replay starts as a retest pending interpretation. Programs never resolve a statement.

## Lean checks and export

An implementation edit immediately invalidates the old consumer receipts. On the next edit, check or finalization of a selected proof, the [refresh planner](src/model/refresh.rs) walks its stale inputs in dependency order. It compares names, conclusions, ordered premises and input identities across the changed revisions, including helpers already updated by a teammate. Only inherited proof-to-proof links may advance automatically. Refreshes and job admission share one transaction. A shared helper advances once and other branches remain stale. Explicit pins, frozen objectives and historical reads retain their original meaning.

The [assembly planner](src/plan.rs) uses an explicit stack to preserve dependency order at any depth that fits available resources. It emits each shared declaration once and rejects cycles and conflicting versions before starting Lean.

1. [Pinned sources](src/plan.rs) and the submitted proof share a single theorem renderer. The [Rust planner](src/lean.rs) constructs an independent reference statement from the goal, its fixed definitions and any explicit premises. It assembles a candidate from those inputs plus helper declarations and tactics. Imports, declarations, sections and diagnostics are handled with Lean.
2. The [Lean verifier](lean/Verify.lean) elaborates the reference and candidate, compares the named theorem and referenced declarations, reports goals and gaps, and replays the module in the kernel. Its axiom audit visits every local declaration, including private and unused bodies, and queries Lean once per distinct imported dependency. Allowed axioms are `propext`, `Classical.choice` and `Quot.sound`. The placeholder in the internal reference is excluded from the exported candidate.
3. Ordinary checks can reuse an existing compiler for up to 60 seconds between Lean jobs. A failed or abandoned worker releases its cache. Certification starts a fresh worker and runs the assembled module through stock Lean separately. The receipt identifies the verified theorem, source, target, assumptions, environment and accepted objective.
4. Display and export validate the same proof identity. An ordinary recheck can retain a stronger certificate only for matching inputs, theorem, target, environment and source. A failed recertification supersedes the previous certificate. A conditional proof or side theorem remains exportable on its own terms.
5. [Publication](src/workspace/finalize.rs) provides the same certified source to JSON export and file finalization. Only an unconditional proof or refutation of the original conjecture qualifies for finalization. A receipt digest separates revisions, dependencies and environments in `dist/propolis`, outside the Lean input fingerprint.
6. The [environment fingerprint](src/lean/project.rs) covers the worker, toolchain pin, relevant environment variables, local Lean sources, Lake configuration, manifest and local build contents. A new service requires a fresh check. Projections resolve the environment only when they encounter evidence from this service. Overlapping queries waiting for a scan can share the next one. Verification and publication retain their own content checks.

The root verdict is derived from current evidence. Only a fresh, matching Lean certificate for the full objective or its negation can resolve it. A different formal target supplied later cannot resolve an initially formal question. For an opening question in prose, the agent is responsible for matching the formalization to the original meaning.

After kernel replay, Lean follows local constants from the named theorem’s type and proof. It traces individual declarations before grouping them by source record, so an unused theorem in a shared record cannot add a branch. Rust checks that every edge is reachable from the theorem and points to an earlier input. It binds each record to its submitted revision. The resulting `proofTrace` travels with the receipt to [publication](src/workspace/finalize.rs) and the [desktop snapshot](src/views/snapshot.rs). A missing or partial trace leaves the verdict unchanged. The original pins still govern assembly and invalidation.

Build dependencies first. The verifier compares project source timestamps and available Lake source hashes against compiled imports. The receipt reports coverage. Propolis trusts local code, external packages and the installed toolchain. Rebuild after dependency or compiler changes and review the formal statement against the question. Process limits provide no security sandbox.
