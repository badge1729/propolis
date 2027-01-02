# Propolis architecture

One local executable serves a project. Each investigation has a root statement and an immutable history. The host agent chooses a strategy, delegates work and judges the mathematics. Propolis remembers the exact inputs, executes trusted work on request and reports what was checked.

```text
CLI · JSON Lines · MCP                    Workspace viewer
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

Plugin startup selects an explicit project, a host project or a discovered project. A cache launch without a project uses one per-user directory at `~/.local/share/propolis/workspace`. It uses the same title index, root IDs, service and archive format as any other project. Plugin directories are excluded from implicit discovery and explicit selection.

The [protocol](src/protocol.rs) normalizes [legacy requests](src/compat.rs) and checks the [public schema](src/protocol/schema.rs). The [decoder](src/protocol/command.rs) separates queries from [changes](src/protocol/change.rs), resolves shortcut references and rejects conflicting options before opening a transaction. [Workspace](src/workspace.rs) owns the writer, workers and shutdown. JSON Lines preserves request order.

The [MCP server](src/transport/mcp.rs) accepts per-request discovery metadata and the older initialization handshake over stdio. [Named tools](src/transport/mcp/tools.rs) use the protocol’s primary operations and schemas. The CLI’s `run` operation is named `propolis_experiment` in MCP. Only `propolis_run` accepts arbitrary operation names. The host supplies trusted project directories at startup. Each request selects a client before dispatch, so simultaneous calls cannot change one another's destination. The [portable plugin](plugins/propolis/) launches the Rust executable directly. The release ZIP includes the matching binary and the source checkout uses PATH. Both pass the plugin directory to the workspace guard. The engine has no harness-specific behavior.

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

The [project index](src/transport/catalog.rs) merges independent owner registrations with a disposable history of projects started or joined by this installation. The CLI and viewer use the same inventory to check leases and read committed summaries without extending the idle timer. The viewer can reuse inactive picker labels for up to 30 seconds. Live leases and selected frames are always checked independently. Desktop reads carry the displayed project, investigation, frame generation and revision. A delayed result cannot follow a switch to a different investigation. On Windows, automatic launch reserves one viewer before spawning and completes on readiness. A failed attempt can retry after a minute.

Both viewer hosts use the same [monitor](src/desktop/bridge.rs) and embedded renderer. Windows sends messages over the WebView2 host's standard streams. On macOS and Linux, `propolis ui` starts a [temporary loopback listener](src/desktop/browser.rs) for the browser tab. The listener serves a fixed set of assets and checks the host, origin and per-launch token on workspace requests. The page selects catalog entries by ID. Native dialogs supply archive paths.

The [managed runtime](src/setup/managed.rs) shares the default CLI installation across native plugins. The plugin can seed a missing installation from its own binary. All managed sessions hold a shared lock on a stable file, including pinned clients. Installers call Rust to set or repair the policy. A successful check allows another check after a day. A failed or deferred attempt can retry after 15 minutes. The updater releases the session lock during network I/O and reacquires exclusive access before activation.

The [updater](src/setup/update.rs) owns replacement and rollback. A shared startup lock excludes activation. The updater stages any required recovery copies before retiring idle services. Each owner rechecks for active work before stopping. Before a downgrade, both versions must agree on the digest of each affected research stream. Audit and serialization use one read-only snapshot for current layouts. Older layouts use the archive writer’s private migration path. The updater runs installers and candidate commands under the shared process supervisor. The v0.5.0 candidate supplies this digest through its archive manifest. If activation fails, the updater releases both locks and attempts to restart the owners it stopped. The pending receipt records both executable digests. Recovery publishes the staged policy only if the installed digest matches the replacement. Otherwise the old policy stays in place. CLI and plugin startup finish interrupted switches.

## One revision model

A [record](src/model.rs) is a **document**, **statement**, **definition**, **proof** or **program**. The root is a statement. A prose argument is a document with a conclusion. Older editorial labels load as documents. An area is an optional label, and an author is provenance. Any agent with access to the project can contribute.

A record keeps identity, metadata, source text and links together. Its [typed body](src/model/body.rs) determines the kind and holds the fields specific to it. Only statements carry propositions and imports, only proofs have declaration names, and only programs carry witnesses. Edits and stored revisions use the same conversion rules. SQLite and agent responses keep the existing flat fields.

[Work areas](src/model/area.rs) use a spaced slash to separate topics. New records can inherit the common branch of their inputs. Queries and the desktop derive the hierarchy from the labels on current records. There are no folder records to synchronize. Changing a label leaves proof dependencies and checks intact.

- A **revision** identifies the exact saved text and metadata. Editing requires the current revision. Restoring creates a new revision.
- The **version** advances on material changes. A title supplies the claim whenever it is the only text. A generated title follows its body and an authored title survives edits. Whitespace alone is never a formal claim. Changing a program's input revision changes its stdin. Rerunning a saved program can change its output. Both invalidate consumers.
- A **link** pins the target ID, revision and version within one investigation. Reusable references carry the root UUID across the protocol boundary. `proves` and `refutes` give a direction. `requires` records a premise. [Record edits](src/model/edit.rs) resolve `uses` on prose to an `input` evidence link before matching pins. Lean retains `uses` for declarations and helper proofs. Programs get ordered `input` links from `inputs`. These dependencies must be acyclic. `related` is navigational and can form cycles.

[Validation](src/model/validation.rs) checks link types and cycles. Material shortcuts accept exact revision pins. An ID alone is valid only on the first material version. Changes propagate staleness transitively. A formal root freezes its definition chain at the recorded revisions. Revision 1 preserves the original question. After any replacement of a formal target, both queue admission and export require [explicit acceptance](src/store/objective.rs) of the replacement. A pinned statement check or unconditional root proof also seals the elaborated target and its reachable declarations. Publication compares this identity even across restarts.

## Persistence and reads

[SQLite](src/store.rs) stores revisions, heads, dependencies, events, jobs and large content-addressed values in `.propolis/workspace.sqlite3`. Each payload commits or rolls back with its reference. [Schema 6](src/store/schema.rs) is the v0.5.0 baseline. New workspaces are created directly from the current schema. Existing workspaces require a supported version and matching structure. Future upgrade steps share a transaction and a [recovery snapshot](docs/operations.md#back-up-and-upgrade).

A [write](src/workspace/write.rs) and its optional job commit together. A label edit loads the subject and its inputs, then reads competing proofs for the reply after commit. Material edits follow affected consumers and the prerequisites of new or restored links. History, job listings and standalone exports use read-only snapshots.

[Local path checks](src/local.rs) keep locks and data in the selected project. A missing database with recovery files blocks creation. Each [read-only connection](src/store/observe.rs) pins the schema and rows in one transaction, including for backups and audits.

[Area and kind queries](src/store/projection.rs) select matching heads and the dependencies needed for their verdicts. The reverse index includes citations for display updates. Only material dependencies participate in invalidation. [Discovery](src/store/catalog.rs) reads bounded summaries. Home reads each project's summaries, latest activity and file counts in one query. An indexed title lookup checks for ambiguity before loading a single body. File-only search skips workspace records. Historical reads load the requested revision directly.

Immediate and deferred jobs share a [paged reader](src/reading.rs) for saved and scratch results. Each response identifies the submitted revision and job. Continuations preserve the exact result, field and requested page.

[Projection](src/model/projection.rs) pairs each stored record with its current evidence and available actions. Views borrow its identity and links directly. Focused reads evaluate related proof evidence without rendering unrelated documents. A submitted receipt belongs only to its exact revision. [Context](src/views/context.rs), [search](src/views/search.rs), the graph and [desktop](src/views/snapshot.rs) use the same [row](src/views/row.rs) and dependency resolution. Independent review loads the selected record and its prerequisites, excluding competing attempts and prior verdicts. The [generated tests](tests/invariants.rs) compare these views against a separate history of edits, restores and accepted inputs.

## Execution and evidence

The [planner](src/plan.rs) builds a Lean task or a program task. The [queue](src/store/jobs.rs) distinguishes the job phase from the worker outcome. A proof needing repair is a finished check. The [evidence reader](src/evidence.rs) decodes proof identity and replay flags separately from extensible diagnostics. Only the typed evidence participates in certification. Storage decodes each job into an owned `Job` and its optional `WorkerResult`. The scheduler, store, evidence checks and publication path share those types. The indexed SQLite identity must agree with the decoded metadata. A terminal result must match both its lane and the recorded phase.

The store decodes activity into `Event` records. Views use typed record identities, versions, pins and outcomes for indexing and selection. Rendering can select fields from a JSON response, but the response cannot authorize a job transition or proof. Serialized worker requests, arbitrary experiment witnesses, diagnostic extensions and historical archive payloads retain their original JSON vocabulary.

[Workers](src/workspace/jobs.rs) run outside the writer lock. Each project has one Lean lane and two program workers. The [job store](src/store/jobs.rs) validates identity, legal transitions and the lane’s allowed outcomes against the durable submission. Lean jobs go through startup before running. A material edit withdraws affected jobs in its transaction and signals running processes after commit. Crash recovery marks unfinished jobs interrupted. A client that stops waiting can resume by job ID.

Scratch work follows the same queue and leaves a job receipt. It never creates a head, seals a goal or contributes a verdict. Diagnostic comparison requires a matching target, direction, premises, definitions, imports and Lean environment. A missing diagnostic can reflect a parse failure. Only a successful check establishes a proof.

A program receives its ordered snapshots through a seekable file. The planner and archive verifier build each input from the same pinned revision and prior result. The verifier checks the source and stdin hashes without executing the program. A scoped witness travels with the first input, the tested statement. Retesting creates a separate record against the reviewed revision. Programs never resolve a statement.

## Lean checks and export

An implementation edit invalidates the old consumer receipts. On a proof edit, check or finalization, the [refresh planner](src/model/refresh.rs) walks stale inputs in dependency order. It compares names, conclusions, ordered premises and input identities across changed revisions, including helpers already updated by a teammate. Only inherited proof-to-proof links may advance automatically. A label change cannot trigger a refresh. Refreshes and job admission share one transaction. A shared helper advances once and other branches remain stale. Explicit pins, frozen objectives and historical reads retain their original meaning.

The [assembly planner](src/plan.rs) uses an explicit stack to preserve dependency order at any depth that fits available resources. It emits each shared declaration once and rejects cycles and conflicting versions before starting Lean.

1. [Pinned sources](src/plan.rs) and the submitted proof share a single theorem renderer. The [Rust planner](src/lean.rs) constructs an independent reference statement from the goal, its fixed definitions and any explicit premises. It assembles a candidate from those inputs plus helper declarations and tactics. Imports, declarations, sections and diagnostics are handled with Lean.
2. The [Lean verifier](lean/Verify.lean) elaborates the reference and candidate, compares the named theorem and referenced declarations, reports goals and gaps, and replays the module in the kernel. Its axiom audit visits every local declaration, including private and unused bodies, and queries Lean once per distinct imported dependency. Allowed axioms are `propext`, `Classical.choice` and `Quot.sound`. The placeholder in the internal reference is excluded from the exported candidate.
3. Ordinary checks can reuse a compiler for up to 60 seconds between Lean jobs. Incremental proof states belong to the import environment that created them. A worker that changes environments finishes the current request and exits, releasing the loaded modules. Certification starts a fresh worker and runs the assembled module through stock Lean separately. The receipt identifies the verified theorem, source, target, assumptions, environment and accepted objective.
4. Display and export validate the same proof identity. An ordinary recheck can retain a stronger certificate only for matching inputs, theorem, target, environment and source. A failed recertification supersedes the previous certificate. A conditional proof or side theorem remains exportable on its own terms.
5. [Evidence](src/evidence.rs) determines what each check proves and whether a prior certificate still applies. [Certification](src/workspace/certify.rs) validates the current proof and objective for JSON export, independent replay and [publication](src/workspace/finalize.rs). Only an unconditional proof or refutation of the original conjecture qualifies for finalization. [One publisher](src/publication/mod.rs) stages Lean exports and both paper formats. It rechecks the selected certificate before committing a complete directory and compares the full file inventory before reusing an existing directory. A receipt digest separates revisions, dependencies and environments in `dist/propolis`, outside the Lean input fingerprint.
6. The [environment fingerprint](src/lean/project.rs) covers the worker, toolchain pin, relevant environment variables, local Lean sources, Lake configuration, manifest and local build contents. A new service requires a fresh check. Projections resolve the environment only when they encounter evidence from this service. Concurrent workspace requests can share a scan only if it starts after all of them arrive. The Lean worker still makes its own observations before and after verification. If an observation fails, live reads withhold current status and report the cause in `environmentWarning`. A completed interactive proof check returns the environment checked by the worker before and after elaboration. Later reads, verification and publication check freshness independently.

Live reads and independent replay use the same [resolution rules](src/evidence.rs). They retain all eligible proofs of a goal, flag opposing conclusions as a conflict and exclude conditional proofs from resolution. Only a fresh, matching Lean certificate for the full objective or its negation can resolve it. A different formal target supplied later cannot resolve an initially formal question. For an opening question in prose, the agent is responsible for matching the formalization to the original meaning.

After kernel replay, Lean follows local constants from the named theorem’s type and proof. It traces individual declarations before grouping them by source record, so an unused theorem in a shared record cannot add a branch. Rust checks that every edge is reachable from the theorem and points to an earlier input. It binds each record to its submitted revision. The resulting `proofTrace` travels with the receipt to [publication](src/workspace/finalize.rs) and the selected desktop document. The [snapshot](src/views/snapshot.rs) API includes traces by default. The viewer requests compact frames and loads one trace using the same revision and job checks as the document reader. A missing or partial trace leaves the verdict unchanged. The original pins still govern assembly and invalidation.

For a compact snapshot, the desktop sends the previous `pageGuard` and the last event sequence as `since`. The guard covers the investigation, sequence, service epoch and relevant Lean environment. An unchanged guard skips projection. For a single isolated document change the service returns one `document` card and a fresh event window. The bridge forwards the change to the renderer. The renderer checks the project, root, guard and sequence before moving the card to the end in revision order. A mismatch requests a full frame. Dependencies, missed events and verification changes trigger a full projection. Omitting the guard always requests a full frame.

Build dependencies first. The verifier compares project source timestamps and available Lake source hashes against compiled imports. The receipt reports coverage. Propolis trusts local code, external packages and the installed toolchain. Rebuild after dependency or compiler changes and review the formal statement against the question. Process limits provide no security sandbox.

## Portability and independent checks

The CLI takes a [SQLite online backup](https://sqlite.org/backup.html) from a read-only connection. Packing and verification upgrade older supported schemas on the disposable copy. SQLite remains the only live project store. [Migration backups, packing and live verification](src/portable.rs) share one snapshot routine. It captures committed work and rejects changes detected when it compares the source inventory and hashes again. Before extraction, the reader bounds the ZIP directory, checks paths, sizes and local metadata, and matches every entry to the manifest. Each file is hashed as it streams into staging.

The [archive adapter](src/store/research.rs) writes the [version 2 research stream](docs/prop-format.md) from an audited disposable copy. Import uses ordinary revision and attempt insertion to rebuild local indexes and attachments, retaining original activity. The v2 adapter defines its own attempt and activity fields independently of the SQLite serializers. The audit checks revision and saved job order against event sequence, which stays authoritative even when timestamps coincide. Service epochs, database checksums and live cursors stay outside the portable data. The same audit runs on both representations.

Like [Cargo package verification](https://doc.rust-lang.org/cargo/commands/cargo-package.html), a trusted replay builds from a clean copy. It also checks that Lake preserves the manifest, following the [locked dependency model](https://docs.astral.sh/uv/concepts/projects/sync/). Ordinary research and offline inspection need no packaging tools.

[Replay](src/portable/verify.rs) uses the saved revisions and rejects stale pins. It groups compatible linear helper chains in dependency order and reports the source digest for each successful group. Lean checks every named helper against its own statement and Rust checks the source of each declaration. Only a finished Lean check that reports an error or open goal splits a group. Invalid inputs are reported locally. A failed worker stops further replay. The original objective is checked separately. Replay writes only to the disposable copy. Each group and publication check gets the remaining verification budget, including compiler startup.

| Guarantee | Enforcement | Regression coverage |
| --- | --- | --- |
| A single committed history survives crashes and full disks | Store transaction, WAL and recovery | `src/store/tests.rs`, `tests/transport.rs` |
| A conflicting edit cannot replace another agent's revision | Writer revision checks | `tests/invariants.rs`, `tests/transport.rs` |
| An archive cannot import a service or resume its jobs | Entry allowlist, staged extraction, store audit and normal writer recovery | `tests/portable.rs`, `src/store/observe.rs` |
| A prior check cannot resolve an imported problem | Session epoch and environment in the evidence projection | `src/store/observe.rs`, `src/workspace/jobs/tests.rs` |
| A conditional or revised theorem cannot silently close the original | Objective acceptance, pinned proposition and finalization | `tests/simplicity.rs`, `tests/portable.rs` |
| Certification stays independent of draft caches | Lean worker lifetime and fresh replay | `src/lean/tests.rs`, `scripts/test-publication.mjs` |
| An interrupted upgrade retains a verified rollback | Installer switch and recovery | `src/setup/update.rs`, `scripts/test-install.mjs` |

The warm Lean process retains parsed inputs for the last draft only. A provider must match its entire source at the same position. Lean still checks the assembled source and a fresh worker handles certification.

Run `node scripts/test-scale.mjs PATH_TO_BINARY 250 5 --lean` to measure a chain of helper proofs, repeated edits and invalidation. Use `--wide` for parallel branches or `--persistent` to include the project service. Compare timings on the same machine, build profile and Lean version. Reported peak memory excludes child processes. CI checks stale propagation without a wall-clock threshold.
