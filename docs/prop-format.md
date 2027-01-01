# Propolis research archive

A `.prop` file is an uncompressed ZIP. Propolis has written version 2 since 0.5.0. Read the [sample archive](../tests/fixtures/research-v2.prop) with any ZIP and JSON reader.

## Compatibility

The manifest version selects the archive reader. The application version identifies the writer. Neither the local database schema nor the service protocol determines the archive format.

Propolis 0.5.0 establishes the compatibility baseline with archive version 2 and workspace schema 6. Future releases must read these formats. An incompatible change to the interpretation of a field requires a new format version and a retained reader. The application, service protocol and database schema can evolve independently.

## Files

| Path | Contents |
| --- | --- |
| `manifest.json` | UTF-8 object with `format` equal to `"propolis"`, integer `version`, writer version string `propolis` and `files` |
| `research.jsonl` | UTF-8 research stream, required for version 2 |
| `lean-toolchain` | Lean version pin |
| `propolis-assets/` | Optional experiment inputs and other user-selected files, preserved byte for byte |
| Lean project paths | Optional project sources, Lake configuration and dependency manifest |
| `dist/propolis/<package>/` | Supported publication files, including sources, PDFs and receipts |

The manifest maps each payload path in `files` to the lowercase SHA-256 digest of its exact bytes. It excludes itself. Inventory keys and ZIP names must be unique. Each ZIP entry must be a regular file with a matching local name and central directory entry. The reader checks sizes, CRC-32 and non-overlapping payloads, including entries written with a trailing data descriptor.

Paths are relative, slash-separated and at most 1,024 UTF-8 bytes. Each directory has one spelling. Components must remain distinct after Unicode canonical normalization and case folding. Windows device names such as `COM1` are reserved on every platform. Names such as `Comp.lean` are portable. See the [path allowlist](../src/portable.rs).

The reader checks the inventory before writing any payload. Limits are 50,000 payloads totaling 16 GiB, a 16 MiB manifest and 256 MiB per research line. A job's line includes its request, all pinned inputs and its result. New submissions reserve room for a terminal receipt. If the result exceeds the remaining space, the job records a failure.

Only place data intended for transfer in `propolis-assets/`. Paths with dot-prefixed components or components named `build`, `target` or `node_modules` are excluded. Use regular files and directories. Links cannot stand in for portable inputs. Use the exact spelling of project paths such as `lakefile.lean` and `propolis-assets` across filesystems.

## Research stream

Each line is a JSON object with exactly one of the following keys. An empty project can have an empty stream. Preserve ordering within each section. Events have strictly increasing sequence numbers across the project. Revision order follows edit events, and saved attempt order follows queue events. Scratch attempts have no queue events. The writer puts revisions first, followed by seals, attempts and events.

**`revision`** contains a complete record at one point in its history. Identify a revision by the triple `(root, id, revision)`. IDs are local to the root. The original problem is revision 1 of the record with `id == root`. Revisions start at 1 and advance by one. `version` identifies the revision establishing the current mathematical inputs and can stay unchanged for editorial changes.

- Required fields are `root`, `id`, `revision`, `version`, `kind`, `title`, `content`, `formal`, `modules`, `name`, `language`, `area`, `agent`, `updated`, `scope`, `tag` and `links`. Unused strings and arrays are empty.
- Kinds are `problem`, `statement`, `definition`, `proof`, `argument`, `note` and `experiment`. Optional values are `generated_title` when true and `witness` for experiments.
- Each link holds `id`, `revision`, `version` and `rel` within the same root. Preserve list order. Relations include `uses`, `proves`, `refutes`, `requires`, `input` and `related`. A link can refer to a record later in the stream.

**`seal`** binds `root` and `version` to the Lean objective `hash`. Each seal requires a matching successful attempt.

**`attempt`** contains a historical computation or proof check. Preserve the attempt `id`, `root`, `subject`, `revision`, `version`, `lane` (lean or program), terminal `status`, `request`, `result` and any additional metadata such as scratch scope, author, environment, comparison references, evidence and timing. Treat request and result as opaque JSON unless their semantics are understood. Values include large inputs and outputs inline. Never resume an attempt. The snapshot records unfinished work as interrupted. Live service epochs and internal payload hashes are excluded.

**`event`** preserves the positive integer `sequence` and activity `data` including the root, record ID and revision. Events capture the original chronology, including earlier job transitions. Derive current state from revisions and terminal attempts. Replay edits in event order using the same object, link and cycle checks as live edits. Each edit event must match its revision, including the author, title and timestamp. Revision actions are `open`, `write`, `refresh`, `run` and `restore`. Use UTC timestamps with millisecond precision, such as `2026-12-30T13:51:29.242Z`. Job events must agree with the corresponding submission, startup, execution and completion timestamps. A dependency must already exist when referenced. Later edits can make an earlier result stale without invalidating its history. For saved jobs, check the entire sequence against the scheduler, including the initial queue event and the terminal state. Scratch jobs have no activity events.

For successful saved Lean jobs, reconstruct the submission from the original revisions, including the goal, premises, definitions and helpers. Check proof receipts against the theorem name, environment, source digest, verification mode and kernel replay status. An unconditional proof of the root must match the seal for its target version.

For completed experiments, check the execution phase, zero exit code and hashes of the source and input array. Rebuild inputs in order from pinned revisions, including earlier program results. This check never executes the experiment.

Receipts with `environment.inputEncoding` set to `json-exact` preserve decimal digits. In v0.5.0, reading a decimal witness through a binary float could change its last digit. The historical reader also checks the exact value that one pass through the old decoder produced. It never rewrites the saved number.

## Validation and recovery

Verify the inventory and digests before import. Rebuild a fresh workspace, validate revision history, pins, seals, attempts and events, check recognized publication packages and then publish the new directory. Unknown versions fail without replacing the source or creating a partial destination. Treat prior evidence as historical. Offline checks establish consistency only. Review code before trusted replay.

The [frozen workspace](../tests/fixtures/workspace-v0.5.0.zip) contains the same investigation as the evidence archive. Its ZIP wrapper is only for storing the test files in Git. The [compatibility test](../tests/portable.rs) opens both representations, compares their histories, appends an edit, repacks and restores them.

The [evidence fixture](../tests/fixtures/evidence-v2.prop) preserves two Lean attempts, their events and a sealed objective. Each non-scratch attempt must have a matching final event, and each job event must identify an existing attempt on the same revision. A bound seal must agree with checked evidence in both directions. These checks establish consistency of the archive. Replay is required to establish a fresh verdict.
