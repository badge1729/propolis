# Working in Propolis

## Start from GitHub

Use `propolis` from PATH or `~/.local/bin/propolis` (`$HOME\.local\bin\propolis.exe` on Windows). If missing, download the [shell installer](https://github.com/badge1729/propolis/releases/latest/download/install.sh) or [PowerShell installer](https://github.com/badge1729/propolis/releases/latest/download/install.ps1) into a temporary directory. Review it and run `sh install.sh` or `& .\install.ps1` there. It verifies the downloaded binary's checksum and prints its absolute path. Use that path immediately if the install directory is outside PATH.

Choose a trusted project directory and one stable title per conjecture. Substitute the actual path and title. The first command creates or resumes the investigation. Use its returned `root` as the UUID in the second command.

```sh
propolis open "Odd squares modulo eight" --project DIR
propolis agent --project DIR --root UUID --agent planner
```

The CLI saves work automatically. No clone, compiler, desktop or MCP setup is needed for notes. Optional commands include `propolis setup codex` or `propolis setup claude` for future discovery, `propolis setup lean` for proof checking, and `propolis update` for a new release.

## Join before writing

Share the project path and root with collaborators. Each agent uses a distinct name. If the question was rephrased, check `propolis list --project DIR` before opening another investigation. IDs like `@1` are local to a root.

Send one JSON object per line to `agent`. For a single call, pipe JSON to `propolis request --project DIR --root UUID -`. Check each response. An agent stream continues after a request error. With MCP, send the same objects to `propolis_run`. An explicit request `root` overrides the default on `agent`, `mcp` or `config`.

- **Open by name** — from a client without `--root`, send `{"op":"open","objective":"Odd squares modulo eight"}`. Matching uses the exact title after trimming whitespace.
- **Existing question** — send `{}` on a scoped client to refresh. Read `areas`, follow the relevant `contextRequest` and check the latest handoff. Search before repeating an experiment.
- **New work** — reuse the exact `area`. Give each record a title that describes its claim or result. A new record inherits an unambiguous area from its links. An explicit empty area opts out.

Use only trusted projects and code. Lean, Lake and experiments run with local privileges, even in memory mode.

## Work one step at a time

In a fresh investigation the following requests illustrate a single line of inquiry. Send each separately. Substitute actual returned IDs. Record the observation only after inspecting the program result.

```jsonl
{"op":"write","area":"Parity","role":"approach","title":"Factor the difference of squares","content":"For n = 2k+1, n² − 1 = 4k(k+1)."}
{"op":"run","title":"Test twenty consecutive products","related":["@1"],"python":"print([k for k in range(20) if k*(k+1)%2])"}
{"op":"write","role":"observation","title":"No odd product below k = 20","inputs":["@2"],"scope":"0 ≤ k < 20","content":"The program returned an empty list."}
{"op":"write","role":"handoff","title":"Prove the parity step","related":["@1","@3"],"content":"**Finding** @1 reduces the goal to parity.\n**Open** @3 covers only twenty cases.\n**Next** Show that one of k and k+1 is even."}
```

Use `related` for navigation and `inputs` for dependencies. A program rerun can make dependent evidence stale. Keep negative results with their scope and a tag such as `counterexample` or `dead_end`.

For a prose proof, send `{"op":"write","role":"argument","proves":"ROOT","content":"..."}` with the actual UUID. Use `role:"approach"` for a possible strategy. Use `kind:"proof"` for Lean code targeting a formal proposition.

## Leave the next agent a decision

Update the area's existing handoff with `edit` and its current `revision`. Name the finding, obstacle and smallest next check. Link the decisive records. Use `addLinks` or `removeLinks` for individual changes. A supplied `links` list replaces every link. If someone edited first, read their revision and merge intentionally.

- **Inspect** — `context`, `search` and `read`. Follow `pageRequest` for the next page and `detailRequest` for the full record. Use `events` with `since` for lossless catch-up.
- **Change** — `write` or `edit`. Preserve the distinction between evidence and judgment. Read a changed input before refreshing its pin.
- **Test** — `run` for experiments, `check` for Lean. For long jobs set `wait:false` and follow `next`. Read the subject again before relying on a result.
- **Certify** — inspect the target, direction and assumptions. Checking a proposition only validates its form. For a proof use `proves` or `refutes` and `certify:true`. A proof with `requires` is conditional. Use `export` on a certified revision. Recheck after a service restart.

Send `{"op":"schema","for":"edit"}` for exact options or `{"op":"guide"}` for a full worked proof. See [Architecture](ARCHITECTURE.md) for versioning and verification rules.

## Developing Propolis

Use disposable fixtures, never live investigations. Run `./scripts/check.ps1` for Rust and renderer checks or add `-Full` for live Lean tests. See [Contributing](CONTRIBUTING.md).
