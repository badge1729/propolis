# Working in Propolis

Use Propolis for the entire investigation, from initial exploration through Lean verification. Work in the same investigation as your collaborators. Choose your own methods, tools and organization. Save work worth revisiting or sharing. Scratch work needs no write-up.

When asked to solve a problem, **continue until Lean certifies the full conjecture or its negation**. If blocked, leave the investigation open and identify the exact gap.

Look for `propolis` on PATH or in `~/.local/bin` and check `propolis --version`. If missing, [install the release binary](docs/getting-started.md#published-releases) and reuse the returned path. This guide covers v0.4.0. For an older installation, see [upgrading a project](docs/operations.md#back-up-and-upgrade). Use a trusted project. Lean, Lake and programs run with your account's privileges.

## Resume before writing

1. Reuse the supplied project directory and `root` UUID. If you need to locate existing work, use `propolis sessions --recent` across projects or `propolis list --project DIR` within one. To start or resume by exact title, run `propolis open "Odd squares modulo eight" --project DIR`.
2. Run `propolis` with the returned `agentArgs`, for example `propolis agent --project DIR --root UUID --agent parity`. Share the project and root with collaborators. Delegate through your existing agent tools.
3. Keep the agent process or MCP connection open across calls. Send one JSON object per line, starting with `{}`. Inspect each reply. For a single call, pipe JSON to `propolis request --project DIR --root UUID -`.

On Windows the viewer opens automatically once per sign-in. Respect a closed window. For a headless run set `PROPOLIS_NO_UI=1`. If the user asks to see the investigation, pass the returned `uiArgs` to the reported executable. Update only when requested, with `propolis update`. Let busy work finish before retrying an update.

```jsonl
{}
{"op":"search","query":"consecutive"}
{"op":"write","area":"Parity","title":"Factor the difference of squares","content":"$$(2k+1)^2 - 1 = 4k(k+1).$$\n\nOne of $k$ and $k+1$ is even, so $8$ divides the difference."}
```

## Resolve the original question

Use `propolis setup lean --project DIR` if needed. Reuse a supplied formal target. For a prose question, set `formal` on the root with `write` and its current revision as soon as the statement is clear. Check definitions, domains, quantifiers and assumptions against the opening question via `originalRequest` when present. Lean cannot check that translation for you.

Develop lemmas and test drafts with `check`. Save a named Lean proof targeting the root with `proves` or `refutes`. Include helpers via `uses` and discharge every extra premise. Follow the proof’s `finishRequest` or send `{"op":"finalize","id":"@3","revision":1}` with its actual ID and revision. Return `file` and `receipt` on success. For in-memory work, [certify and export](docs/operations.md#verify-a-result).

Keep variants as separate statements. A replacement formal target requires [explicit review](docs/operations.md#finalize-a-proof). Proving a different conjecture leaves the original open.

## Keep the mathematics easy to recover

Give documents descriptive titles. Use Markdown headings, lists, tables or fenced code where helpful. Write inline LaTeX as `$x$` and displayed equations as `$$x$$`. Reuse existing work areas when they fit. For a subarea, use a spaced slash as in `Graph theory / Packing`. Revise an existing document as the same idea develops.

- Follow a `team` entry's `readRequest` or send `{"op":"search"}` to browse saved records. Use the returned IDs. To wait for a teammate, follow `eventsRequest` and then `nextRequest` on the event feed.
- Use `context` with a statement ID for dependencies, attempts and evidence. For independent review, give a fresh agent the candidate ID and revision. Use `review:true` and follow the returned read requests.
- Follow `proofsRequest` or send `{"op":"search","kind":"proof"}`. Search by name or type with `query`. Use the theorem's `name` in Lean and include its returned `pin` in `uses`. Draft signatures show what teammates are working on.
- If revising a source could change your conclusion, put its pin in `uses`. Propolis flags dependent notes and arguments for review. Reserve `related` for background.
- In Lean, `uses` supplies definitions and helper proofs. Put assumptions in `requires` and ordered program data in `inputs`. Pass the returned `{root,id,revision}` pin for dependencies and targets. A bare ID works only on the first material version. Edit with `write`, `id` and the current `revision`.
- Send only changed fields. Each link shortcut replaces its group. After changing a helper's tactics, check or finalize the dependent proof once. Use the revision returned by that call. Review changes to names, assumptions, definitions or statements explicitly.
- Use `scratch:true` on inline `check` or `run` for trials. Follow `next` for pending jobs and `pageRequest` for more output. Save reproducible results, assumptions and counterexamples with their tested scope. A finished program only establishes that execution completed.

On a revision conflict, reread the record and reconcile the changes. If a connection drops during a write, inspect saved work before retrying. See [operations](docs/operations.md) for recovery and `propolis guide` for examples. For source changes, follow [CONTRIBUTING.md](CONTRIBUTING.md).
