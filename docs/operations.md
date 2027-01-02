# Running Propolis

[Get started](getting-started.md) · [Agent guide](../AGENTS.md) · [Workspace viewer](../src/desktop/README.md)

## CLI reference

Use a trusted project directory for `DIR` and an investigation UUID for `ROOT`. Without `--project`, Propolis finds the nearest Propolis or Lean project, falling back to the current directory. A `.propolis` directory marks a project even when its database is missing. Use `propolis doctor` to check the layout before attempting recovery.

| Command | Purpose |
| --- | --- |
| `propolis agent "Title" --project DIR` | Open and emit context, then accept JSON Lines for the selected investigation |
| `propolis open "Title" --project DIR` | Create or resume by exact title and exit. Use `open --root ROOT` to resume by ID |
| `propolis sessions` | List running projects, versions and investigations for this installation |
| `propolis sessions --recent` | Include saved projects without starting any services |
| `propolis ui` | Follow work in the Windows x64 viewer or a local browser tab on macOS and Linux |
| `propolis ui --auto off` or `propolis ui --auto on` | Disable or re-enable the first agent's automatic viewer launch each Windows sign-in |
| `propolis ui --project DIR --root ROOT` | Follow one specific investigation through restarts |
| `propolis list --project DIR` | Find existing investigations |
| `propolis status --project DIR ROOT` | Read current research context |
| `propolis request --project DIR -` | Read one JSON request from stdin |
| `propolis agent --project DIR --root ROOT --agent NAME` | Send one JSON request per line |
| `propolis finalize '@3' --project DIR --root ROOT` | Certify a saved proof or refutation of the original conjecture and write the Lean file and receipt |
| `propolis guide` or `propolis schema` | Inspect examples or the request schema |
| `propolis doctor --project DIR` | Inspect the project, Lean pin, service and local runtimes |
| `propolis serve --project DIR` | Keep a service running if the shell reaps background processes |
| `propolis stop --project DIR` | Stop the shared service and cancel outstanding work |

## Move a workspace

Run these commands from the directory containing your project. Choose new names for both outputs.

```sh
propolis pack --project Research -o research.prop
propolis inspect research.prop
propolis restore research.prop Restored
propolis list --project Restored
```

Packing takes a committed SQLite snapshot while the service stays online. Keep external sources and publications still during packing. Inspect and restore check the archive inventory, hashes, database and revision pins without starting a service or running imported code. Restoring opens a new project with the same investigation IDs. Pending work is interrupted. Earlier checks remain historical.

The [version 2 archive](prop-format.md) contains readable JSON Lines, a manifest, Lean sources, project configuration and supported publications. It includes referenced large values inline. It omits caches, installed tools, arbitrary project files and external dependencies. Allow temporary disk space for validation. Keep separate backups of custom data and libraries.

Place portable experiment inputs in `propolis-assets/` under the project root. For example, read `propolis-assets/data/samples.csv` using its project-relative path. Packing and recovery snapshots include these files automatically. Keep private material outside this folder. See the [file selection rules](prop-format.md#files).

Packing, inspection, restoration and offline verification check the same publication receipts and file digests. Finish an incomplete export or move it outside `dist/propolis/` before packing.

## Independent verification

```sh
propolis verify research.prop
propolis verify Restored
propolis verify path/to/publication
```

A .prop backup includes every investigation and scratch job. Review `scratchJobs` and `scratchLogicalBytes` before distribution. Use the publication folder for sharing a finished result.

Offline verification checks the history, file hashes and consistency of publication receipts. It does not run Lean. Review the opening question, accepted formal statement, changes, premise pins and the exact proposition of each root proof. A prose question still needs a human to judge the translation. A publication alone cannot establish what was originally asked.

For trusted projects, run `propolis verify PATH --trust`. Lake and Lean run in a temporary copy with your account's privileges and may download dependencies. Verification checks every saved proof and the attached publication inventories. To rebuild a specific edition, pass its publication directory. The original stays untouched.

- Results include the saved `revision` and direct material `inputPins`. Editorial revisions can share a material version. A successful `batchSourceHash` identifies the exact Lean module checked for the group.
- Stale inputs fail replay. Check the proof explicitly in the workspace and pack again. `freshRuns` counts attempted groups, including retries to isolate diagnostics. An `aborted` message explains an interrupted run. Unchecked proofs receive no verdict.
- By default, a failed proof or a project with no proofs returns a nonzero exit code. With `propolis verify PATH --trust --require-resolved UUID`, the exit code instead tracks unconditional resolution of that original objective. Other failed attempts remain in the report. An aborted replay always fails.

Receipts record compiler and manifest hashes. The installation, external packages and `LEAN_PATH` are trusted inputs. Verify their freshness separately. Recheck a restored project to establish local evidence.

For troubleshooting, use `propolis doctor --human --project DIR`. Omit `--human` for JSON with findings and recovery actions. The default probe checks executable selection, write access, the existing service, local Lean version and Lake dependencies. Use `--check` for an actual Lean check in a trusted environment.

## Share a project service

The CLI starts one service per persistent project on demand. Automatic services exit after 30 idle minutes. Clients use a local named pipe on Windows or a Unix domain socket on Linux and macOS. The service opens no network port. Stop the service before moving a project directory. After a timeout or disconnect, check history and jobs before retrying a write. The edit may have committed.

Use a matching client and service. Let active work finish and stop older services with their original executable before switching. Keep pre-v0.5.0 projects with the executable that created them.

Use the same trusted account. The [viewer](../src/desktop/README.md) and `sessions` list projects this installation started or joined, including projects served by another compatible installation. They keep 24 recent paths plus active projects. Each owner registers independently so a damaged recent list cannot block work. Browsing does not start a worker or keep an idle service alive.

On macOS and Linux, run `propolis ui` and keep the terminal open. The [viewer](../src/desktop/README.md) serves the bundled interface on loopback. Keep the launch link private. Opening it in another tab transfers control to that tab. Reload to reconnect. Check the destination before retrying a transfer. Archive dialogs on Linux require Zenity or KDialog.

On Windows x64, the first successful agent request that identifies an investigation opens one shared viewer per sign-in. If startup fails before the viewer is ready, another request can retry after a minute. Closing it suppresses future automatic launches until the next sign-in. Set `PROPOLIS_NO_UI=1` to keep a particular run headless. Explicit launches and offscreen captures remain available.

- Windows desktop clients and isolated shells share `.propolis/sessions` inside the project. Propolis creates this directory with a protected access list for the current user and checks it before use. It refuses redirected or broadly accessible session directories. The project list lives in a private `.propolis-sessions` folder beside the executable when writable. Otherwise it uses the profile's temporary session directory. If clients cannot share the list, use `propolis ui --project DIR` to connect directly.
- Linux and macOS clients use `propolis-<uid>` under `$XDG_RUNTIME_DIR` or the temporary directory if unset.

To isolate sessions, point `PROPOLIS_WORKSPACE_SESSION_DIR` at a new absolute local path outside the project. Existing directories must be private to your account (protected owner-only permissions on Windows, mode `0700` on Unix). Use that same setting for the agent, viewer and updater. Each override isolates both discovery and communication. Updating or rolling back the same executable still requires all its project services to stop, including those using another directory.

- When Windows ties child processes to the launching command, that client waits for other in-flight calls to finish before it exits. For detached jobs (`wait:false`) or work that needs to outlive the shell, run `propolis serve --project DIR` in a persistent terminal.
- Once the service has started, check `serviceRunning` with `propolis doctor --project DIR` from each client. If the project is locked but the service is unreachable, compare paths and permissions with the original session. Changing the session directory cannot create a second owner.

For the [Rust library](../src/lib.rs), use `Workspace` to own the project or `transport::Client` to join a service. Supply a trusted CLI path to `Client::with_autostart` to enable automatic startup.

## Work on a conjecture

Check each `agent` reply for `"status":"error"`. A failed request leaves the stream open, so a successful process exit alone cannot confirm that every request succeeded.

A title on `agent` produces one initial reply before the first request. On a stream started without a title, send `{"op":"open","objective":"Title"}` to create or resume by title. Initial `content`, Lean `formal` and `modules` are optional. Share the returned `root`. In a project with multiple investigations, set `--root ROOT` on the client or include `root` on subsequent requests. With a root already selected, send `{}` to resume. An explicit `root` or `open` with an `objective` overrides `--root` for that request only.

`open` never overwrites existing work. Use the supplied Lean target when present. To formalize an existing prose question, read its root statement and use `write` with the returned ID and revision. For example, `{"op":"write","id":"ROOT","revision":1,"formal":"∀ k : Int, (2*k+1)^2 % 8 = 1"}` formalizes the [odd squares example](getting-started.md#resolve-it-in-lean). Study variants in separate statements.

| Request | When to use it |
| --- | --- |
| `{}` | Resume the investigation |
| `{"op":"jobs"}` or `{"op":"history","id":"@2"}` | Follow `pageRequest` unchanged to keep browsing past new submissions and edits. For lists and graphs, follow `restartRequest` when returned. |
| `{"op":"search"}` | Browse saved records, newest first. Follow `readRequest` for one revision or `pageRequest` for more results |
| `{"op":"context","id":"@1"}` | Inspect one statement, its dependencies, prior attempts and downstream use |
| `{"op":"context","id":"@2","review":true}` | Review an attempt and its exact inputs without prior verdicts |
| `{"op":"read","id":"@2"}` | Read a record. Follow `pageRequest` or `detailRequest` if truncated |
| `{"op":"write","id":"@2","revision":1,"append":"Checked the base case."}` | Amend a record. On conflict, reread before retrying |
| `{"op":"search","query":"Nat.add_comm","mathlib":true}` | Look for a declaration in locally available Mathlib sources |
| `{"op":"schema","for":"run"}` | Inspect the fields for an operation |

Omit `id` and `revision` on `write` to add a record. With a `proves` or `refutes` target, `content` gives a prose argument and `lean` supplies a proof draft.

On edit, send only the fields that changed. For example, `{"op":"write","id":"@5","revision":2,"uses":[{"id":"@3","revision":4}]}` replaces the helper list while preserving the target, assumptions and background. Omit a list to keep it or supply `[]` to clear it. The conclusion has one slot shared by `proves` and `refutes`. For lower-level edits use either a complete `links` array or `addLinks` and `removeLinks` separately from the shortcuts.

Work areas are optional. A new record inherits the most specific area shared by its labeled inputs. For example, inputs from `Graph theory / Packing` and `Graph theory / Covering` give the result the area `Graph theory`. Background references guide placement only when no input has a label. Unrelated areas leave the record unassigned. Set `area` to choose a different topic or `""` to leave it unassigned. Edits keep the existing area unless you change it.

Follow an area's `contextRequest` to see its subareas. An area filter on `context`, `search` or `library` includes descendants and ignores case and extra whitespace. Only a spaced slash creates a subarea, so `Z/nZ` stays together.

| What the author means | Field | Effect |
| --- | --- | --- |
| My conclusion relies on this work | `uses` in prose | A change to the evidence flags the conclusion and its dependents for review. |
| My Lean code needs these declarations | `uses` in Lean | Includes definitions and, for proofs, helper proofs in dependency order. |
| My argument assumes these statements | `requires` | A Lean check proves an implication. |
| My program reads these records | `inputs` | Supplies exact snapshots on stdin, in the order listed. |
| This inspired the approach | `related` | Keeps a reference without propagating staleness. |

For example, after saving a successful experiment as `@1`, write a note that relies on its result.

```jsonl
{"op":"write","title":"Cases checked","content":"The identity holds for n from 0 through 11.","uses":[{"id":"@1","revision":1}]}
```

If the experiment changes or runs again, review the note. An independent Lean proof can cite the note as `related`. Prose `uses` and the existing `inputs` spelling both return `rel:"input"` on reads. When converting a note into Lean, replace its evidence links with the actual formal dependencies and keep any background separately.

Pass the returned `pin` unchanged, as in `"uses":[{"root":"ROOT","id":"@1","revision":2}]`. A pin for a different investigation is rejected. Within the selected investigation you can also specify ID and revision alone. Material shortcuts accept a bare ID only on version 1. An explicit `links` entry without a revision selects the current head. Changing the only text of a claim, even a document title, invalidates its dependents.

For independent review, include the candidate's `revision` with `review:true`. Follow the returned requests to keep the same evidence and omit authorship and verdict metadata across pages. Review shows the target and premises. Only completed, current runs supply output. The saved prose and program output can still contain names or conclusions.

Follow the `pageRequest` from a search. If the ranking changes between pages, use the returned `restartRequest` to avoid skipping or duplicating results.

## Choosing an investigation

Exact matches resume. If only capitalization, spacing or a trailing question mark differs, Propolis reports existing candidates before creating anything. Compare the mathematics, especially case-sensitive symbols. Resume with `agent --root ROOT` or use `agent "Title" --distinct` to create a separate investigation. JSON callers can pass `distinct:true` with `open`. This never bypasses an exact match.

## Follow teammates

A stale edit returns `code: "revision_conflict"` and a `next` request pinned to the newer revision. Read it and reconcile the changes before submitting a new edit. Propolis never retries a conflicting edit automatically.

Keep one `propolis agent` or MCP process open for a sequence of requests. Follow `proofsRequest` or send `{"op":"search","kind":"proof"}` to browse declarations with checked proofs first. Add `query` to find a theorem by name or type. Each signature comes from the target and ordered premises. For long types follow the detailed `readRequest`. A draft signature helps other agents coordinate. To reuse a checked theorem, include the returned `pin` in `uses` and call its `name` in Lean.

Give each contributor a distinct `--agent NAME`. Live reads and writes can show recent `team` entries with a `readRequest` for each saved revision. Follow `browseRequest` from context to list saved records. An empty investigation omits browse and watch links by default. Use `detail:true` for full navigation.

To wait for new work, send the returned `eventsRequest`. It waits up to ten seconds for an edit or job update anywhere in the investigation. Follow the event feed's `nextRequest` to continue from the last event, even after an empty reply. Set `waitMs` to `0` for an immediate reply. Record events link to the saved revision and job events link to the exact run or check. A context refresh with `since` summarizes changes and offers `eventsRequest` from that same starting cursor for the full log. When `changesTruncated` is true, follow `eventsRequest` to recover omitted edits before advancing the cursor.

## Run an experiment

Check `doctor` for Python, JavaScript, Rust, shell, SymPy, Sage, PARI/GP and Z3. Install only what the investigation needs. Set `PROPOLIS_PYTHON` before starting the service to select a Python interpreter. A bare name uses `PATH`. Relative paths resolve from the service's launch directory. Try an inline program with `{"op":"run","scratch":true,"python":"print(1**2 > 1)"}`.

To keep a reproducible test case, save its program, scope and a non-null JSON `witness` of at most 4,096 encoded bytes and 122 nested containers. Put the tested statement first in `inputs`. The program receives a JSON array on stdin. The first snapshot includes `witness` and `testScope`. PARI/GP and Z3 take self-contained source only.

Test cases appear under experiments. Add `"tag":"counterexample"` only when the case contradicts the statement.

Propolis preserves large integers and decimal digits supplied in JSON. Use an exact parser at both ends when precision matters, such as `json.load(sys.stdin, parse_float=decimal.Decimal)` in Python. A client can round numbers before sending them. For invalid UTF-8 in program output, the receipt includes a warning and replaces malformed bytes with `?`.

```jsonl
{"op":"open","objective":"When does squaring increase a natural number?"}
{"op":"write","title":"Strict increase","formal":"∀ n : Nat, n < n ^ 2"}
{"op":"run","inputs":["@1"],"scope":"Check the boundary n = 1","tag":"counterexample","witness":{"n":1},"python":"import json, sys\ns = json.load(sys.stdin)[0]\nn = s['witness']['n']\nprint(s['formal'], n, n**2)"}
{"op":"write","id":"@1","revision":1,"formal":"∀ n : Nat, 2 ≤ n → n < n ^ 2"}
{"op":"run","id":"@2","revision":1,"against":2}
```

These lines assume a fresh investigation. The final request creates a new program using revision 2 of the original statement. Check whether the witness still applies. Here the values are still equal, but the revised hypothesis excludes 1. Experiments supply evidence and never establish a formal verdict.

## Verify a result

If a live read reports `environmentWarning`, Propolis could not check the Lean environment. The viewer shows the cause and withholds current proof status. Correct the reported problem and read again. If the environment changed, recheck the proof.

After changing a helper's tactics, check or finalize the **consumer**. For example, if `@7` uses `@6` which uses `@2`, write the new body of `@2` and send `{"op":"check","id":"@7","revision":1}` with the current revision. Propolis refreshes the inherited helper pins on that path and checks the assembled source in one job. No intermediate checks are needed.

Use the returned revision for the next edit or export. A refresh records new revisions, preserves the authors and leaves unrelated branches alone. Intermediate proofs get no independent verdict from the combined check. Changed statements, premises, definitions, theorem names or dependency lists require explicit review, even when another agent already updated an intermediate helper. Historical records and exports stay fixed.

An edit returns the IDs it newly marked stale in `invalidated`. If the list exceeds the reply budget, `invalidatedCount` reports its size. Follow `dependentsRequest` to inspect the current dependency network. This includes work that was already stale. For any record, send `{"op":"context","id":"@1","offset":0}` to page through its dependents, direct ones first. Each record appears once with the input that led to it. Follow `pageRequest` until absent. If the network changes, `restartRequest` starts a consistent traversal. Increase `budget` for larger pages, up to 100 records per reply. For a Lean error in a helper, `source` and `revision` identify the input to inspect. Follow `detailRequest` for the complete diagnostic.

An investigation stays open through exploration, written arguments and ordinary Lean checks. **Resolution requires a fresh Lean certificate for the full root statement or its negation.** The root reports `replayed` for a proof and `refuted` for a refutation. These statuses on a helper describe that helper alone.

For a formal check, prepare Lean in the trusted project. This reuses an installed compiler or installs the selected toolchain via [Elan](https://github.com/leanprover/elan). Installing Elan itself needs `curl` and `tar`. Existing `lean-toolchain` pins take precedence over the [built-in default](../lean-toolchain). Build any dependencies of your Lake project first.

```sh
propolis setup lean --project DIR
propolis doctor --check --project DIR
```

The check certifies an in-memory proof about odd squares. Use `propolis demo` to see the exported Lean source. For your own proof, send these lines to `propolis agent --project DIR`. Substitute the returned `root` UUID for `ROOT` and the first completed check's `job.id` for `JOB`.

```jsonl
{"op":"open","objective":"Reflexivity","formal":"∀ n : Nat, n = n"}
{"op":"check","root":"ROOT","proves":"ROOT","lean":"intro n","scratch":true}
{"op":"check","root":"ROOT","proves":"ROOT","lean":"intro n\nrfl","scratch":true,"compareTo":"JOB"}
{"op":"write","root":"ROOT","proves":"ROOT","name":"nat_reflexivity","lean":"intro n\nrfl"}
```

- Scratch runs and checks keep a job receipt without creating a record, pinning a target or publishing a verdict. `compareTo` requires a finished proof check against the same target revision, assumptions and Lean environment. `check.delta` compares rendered goals and errors. Goals can disappear after a syntax error.
- A statement check validates the proposition's form. For a saved proof, inspect the target, direction, assumptions and `check.verification.root`. A proof with `requires` establishes an implication. To finish it, use the implication and proofs of its premises as `uses` in a new check.
- For a side theorem, in-memory project or source-only response, use `check` with the saved proof's `id`, `revision` and `certify:true`, then `export` with that ID and revision. Recertify after a service restart or a change in the Lean environment.

## Finalize a proof

Compare the formal claim with the opening question. Follow `originalRequest` when present. Check the definitions, domains, quantifiers and assumptions yourself. Lean checks the formal proposition and cannot judge whether it captures the prose.

MCP limits a single wait to 30 seconds. Follow the returned `next` request through `propolis_run` until the reply is final. Reuse the same workspace. On the CLI, `finalize` blocks by default. JSON callers can set `wait:false` or `waitMs` to receive a publication ticket. Disconnecting the client leaves publication running. A `cancel` request for the ticket stops packaging, while a shared Lean check can still finish.

Each project service runs up to four publications at a time across all clients, including the CLI. It retains up to 64 publication tickets. If the service restarts or a ticket expires, inspect `dist/propolis` before submitting again. The published files and certification records persist independently of the ticket.

In a persistent project, give `finalize` the saved **proof ID**. Use `proves` to target the root or `refutes` to prove its negation. Discharge all extra premises. The example above creates `@1` in a fresh investigation. Use the ID your write returned.

A saved root draft can return a ready-to-send `finishRequest` with the exact revision. Resuming with `{}` also offers this request when a candidate is available. In memory it requests certification, followed by `export` via `solutions[].nextRequest`. A proposed request carries no verdict.

The first formalization of a prose question needs no extra step. Replacing a formal target, even after clearing it, requires explicit acceptance before checking an unconditional root proof. Review the change and its dependencies before sending `{"op":"check","root":"ROOT","id":"ROOT","revision":2,"pin":true}` with the actual ID and current revision. This seals the target. If the opening question already contained a formal statement, a different target can be certified and exported separately but cannot pass `finalize` or resolve the original. Use scratch checks to explore drafts first.

```sh
propolis finalize '@1' --project DIR
```

Add `--root UUID` when the project has multiple investigations. The command selects the current revision and waits for certification. Use `--revision 1` to require a particular revision. For a large proof, `--timeout-ms` sets the Lean execution limit.

For a [publication package](#publish-a-paper), add the manuscript ID as `paper` to the saved proof's `finishRequest`. For Lean alone, send it unchanged. If the proof is already certified or a paper build failed, send `finalize` directly with the current proof ID and revision.

```jsonl
{"op":"finalize","id":"@1","revision":1}
```

A successful reply has `status:"finalized"`, a `verdict` of `replayed` or `refuted`, and two absolute paths under `dist/propolis/<theorem>-<digest>/`.

- `file` points to `Proof.lean`. It contains the exact module replayed by Lean, with imported modules, definitions and helper proofs from transitive `uses` links in dependency order. External imports still require the corresponding Lean project and packages.
- `receipt` points to `Proof.json`. Compare `originalObjective` with `acceptedObjective`. `verification.objectiveStatus` distinguishes `original`, `firstFormalization` and `revised`. The receipt also records the proof revision, inputs, theorem name, toolchain, axioms and source digest.

The receipt’s `inputs` list includes every helper supplied to Lean. When available, `proofTrace` identifies the proof in `subject` and the local records reachable from its type and proof term in `inputs`. Each `edges` pair lists the consumer ID first and its dependency ID second. For example, `["@5","@3"]` means `@5` uses `@3`. Imported library declarations are outside this trace. If `complete` is false, some local references could not be mapped to records. The [proof map](../src/desktop/README.md#trace-a-result-on-the-map) uses this same evidence automatically.

A failed check produces no new files. Repeating a successful request reuses identical files and preserves local edits. A changed receipt creates a separate directory.

Build dependencies before certification. The verifier rejects newer local sources and source hashes that disagree with available Lake build traces. In `verification.importCheck`, compare `projectModules` with `sourceTimesChecked` and `sourceHashesChecked` to see coverage. Without a matching build record, a preserved timestamp can hide changes. Rebuild from clean sources, including external dependencies, for reproducibility.

## Publish a paper

Save the written proof as an ordinary document in the same investigation. Use a single optional `# Title`, Markdown headings, paragraphs, lists, emphasis, inline code, HTTPS links and LaTeX math in `$...$` or `$$...$$`. If there is no title heading, the document title is used. Keep equations in math mode. Raw TeX documents, HTML and image embeds are unsupported.

```sh
propolis finalize '@3' --paper '@4' --project DIR
propolis finalize '@3' --paper '@4' --format palomar --metadata metadata.json --project DIR
```

The first ID selects the proof, the second selects the manuscript. A plain document needs no links. If you use `proves` or `refutes`, the claim must match the proof's target, version and direction, with no additional `requires` premises. Add `--paper-revision N` to require a specific revision. JSON and MCP calls use the same fields, with metadata supplied inline.

```json
{"op":"finalize","id":"@3","paper":"@4","paperRevision":1,"metadata":{"authors":["Example Author"]}}
```

Return `pdf` and `directory` to the reader. The folder includes the PDF, editable Markdown and TeX, a standalone Lean project, reproduction instructions and a receipt with SHA-256 hashes. Only the Lean theorem is certified. Review the exposition and compare the formal statement with the intended question. Keep edits in the workspace and finalize again to regenerate the package.

The paper build uses Tectonic on PATH or caches a checksum-verified Tectonic 0.17.0 on first use. The first run may need network access for fonts, TeX packages and Lean dependencies. A fresh Lake build must succeed within the ten-minute packaging budget. Use saved definitions for local results and a Lake manifest with pinned GitHub dependencies for external libraries. Only publish trusted projects. Lake can run dependency build code.

### Palomar

Use a [supported Lean release](https://github.com/PalomarRegistry/PalomarSubmission/blob/main/toolchains.json) before starting a Palomar project. The default 4.34.1 is too old. The tested pin is `leanprover/lean4:v4.36.0`. Match any Mathlib pin. Supply the following metadata with the actual human authors, maintainers and disclosures. This example is illustrative. Confirm MIT licensing with the rights holders before using it.

```json
{
  "authors": ["Example Author"],
  "maintainers": ["Example Author"],
  "license": "MIT",
  "description": "Every odd integer has square congruent to one modulo eight.",
  "arxiv": ["math.NT"],
  "automation": "Describe the models, their roles and the tools used.",
  "review": "unchecked",
  "sources": [
    {"title": "The classical odd square congruence", "type": "folklore", "relationship": "formalizes"}
  ]
}
```

For a new proof of a known result, cite the result with `independently-proves`. Reserve `type: original-proof` with `relationship: other` for the first presentation of a result. Review defaults to `unchecked`. The exporter supports the ordinary substantive-development layout with MIT licensing.

The root contains `Challenge.lean` (statement with a placeholder), `Solution.lean` (certified proof), `comparator.json`, `formalization.yaml`, and `LICENSE`. On Linux with Bubblewrap, a failed Comparator blocks publication. If `comparator` is `unavailable`, run `lake comparator` on Linux before submission. Check the [Palomar policy](https://github.com/PalomarRegistry/PalomarPolicy/blob/main/CONTRIBUTING.md) and review the public repository contents before sharing. Propolis does not upload anything or certify registry acceptance.

## Follow a job

After 60 seconds without a Lean job the service releases its idle compiler. The next Lean request starts it again. Saved work and verification status remain available in the same service.

Runs and checks wait up to 30 seconds by default. A completed Lean check reports the inputs verified at completion. Later reads and certification observe the project again. Use `wait:false` for an immediate reply or `waitMs` for a different wait. `timeoutMs` limits execution itself. Interactive checks give Lean up to 120 seconds each for startup, elaboration and fresh replay. Independent `verify --trust` runs share a ten-minute budget across preparation, startup and all replay groups. An explicit `timeoutMs` limits all stages of a Lean job together, excluding queue time. On timeout inspect the reported stage. Retry with a larger `timeoutMs` or `finalize --timeout-ms` if needed.

By default, the CLI waits for certification and packaging. Certification allows one hour plus any explicit Lean timeout (up to 24 hours). Packaging has a separate ten-minute budget. JSON callers can set `waitMs` on `finalize` to limit their wait without shortening either budget.

- An unfinished run, check, publication or job poll returns `status: "pending"`. The phase in `job.status` is `queued`, `starting` or `running`. Send the returned `next` request unchanged until the job finishes. Resubmitting the original request can duplicate work.
- Immediate and deferred results use the same bounded format for saved work and scratch trials. Follow `pageRequest` for more output. Use `{"op":"job","root":"ROOT","job":"JOB","detail":true}` for the full request and result or `{"op":"cancel","root":"ROOT","job":"JOB"}` to cancel one job. A mismatched root is rejected. A finished job can still report proof errors.
- If a job was superseded, inspect the current inputs. If a reply is lost, the service may already have saved the edit or started the job. Propolis never automatically resubmits a claimed request. Query `{"op":"jobs"}` and check the saved records before retrying.

## Back up and upgrade

Workspace compatibility starts at v0.5.0 (SQLite schema 6, archive version 2). Keep earlier projects with their original executable. Propolis rejects unsupported workspaces and archives. Do not change version markers to bypass these checks.

Before upgrading, finish outstanding work and back up the project. A database upgrade saves a recovery directory under `.propolis/before-schema-<version>-<unique>/` with the committed database, portable sources, Lean pin, publications and checksums. Allow space for the copy. Schema changes commit together. Keep the recovery directory until you have verified the upgraded project.

The default installer and native plugin share the executable in `~/.local/bin`. When following the latest release, a successful work session can trigger a background GitHub check. Successful checks are good for 24 hours. If a download fails or a session opens during the download, another session can retry after 15 minutes. The check sends no project data. The updater releases the session lock during download and defers activation if another session starts. A failed download leaves the installed executable available. The next launch picks up a successful update.

| Action | Command or setting |
| --- | --- |
| Update now and follow future releases | `propolis update` |
| Install and hold a version | `propolis update --version X.Y.Z` |
| Restore and hold the previous version | `propolis update --rollback` |
| Suppress background checks for a host | Set `PROPOLIS_AUTO_UPDATE=0` in its environment |

Installing an explicit version pins it, even when the installer reuses the same executable. Close live CLI, viewer and MCP sessions before switching versions or changing the pin. Pinning the running version works offline. If you upgraded with an older updater, launch the v0.5.2 CLI in `~/.local/bin` once to enable shared updates. Standalone copies elsewhere remain manual until you run `propolis update`. An equal or newer build stays in place when following the latest release. Plugin manifests and bundled skills are distributed by the host or local marketplace separately.

The updater verifies the download and its version before contacting any services. It checks the projects in this installation's session directory, then retires idle automatic services. A busy project blocks the switch. Let its work finish and retry. For a foreground `serve`, stop it explicitly after the work finishes. Close older services that predate the project list with their original executable. The next project request starts the updated service. Restart long-lived agents or MCP clients to load the new executable.

Updates and rollbacks use the target version's guide to refresh unmodified Codex and Claude skills. Review the `skills` field for skipped copies. Missing skills stay uninstalled. When upgrading from v0.5.0, run `propolis setup codex` or `propolis setup claude` once for any skills you already use. The v0.5.0 updater installs its own guide.

`propolis update --rollback` restores the previous executable offline after checking the backup against its receipt. Before stopping idle services, Propolis checks the selected project and each affected service. For a newer database it prepares a sibling project using the highest compatible schema and most recent valid snapshot. The response lists these copies in `recoveredProjects`. Later work stays in the original project. If no usable image exists, the downgrade stops. Unselected inactive projects are outside this check.

On a downgrade both readers must agree on the SHA-256 digest of the complete research history for each selected workspace or recovery copy. Readers from v0.5.1 hash the current layout directly from a read-only database snapshot. For an older layout they migrate only a disposable copy, leaving the recovery image readable by the older executable. The v0.5.0 reader needs temporary space for a full archive. Version, schema and guide probes have 30 seconds each. Each installer call and each candidate workspace check has ten minutes. If the check fails, the installed executable stays in place.
