# Using Propolis as an agent

## Start or resume

Use `propolis` on PATH, `~/.local/bin/propolis` or `& "$HOME\.local\bin\propolis.exe"` on Windows.
If missing, download the [shell installer](https://github.com/badge1729/propolis/releases/latest/download/install.sh)
or [PowerShell installer](https://github.com/badge1729/propolis/releases/latest/download/install.ps1)
to a temporary directory. Review it, then run `sh install.sh` or `& .\install.ps1` there.
The installer checks the binary's SHA-256 and prints its path. See [installation commands](docs/getting-started.md).

Use a trusted project directory for `DIR`. Programs, Lean and Lake run with your account's privileges, even in memory mode.

1. Run `propolis open "Odd squares modulo eight" --project DIR` with a stable title for the user's question.
   Exact titles resume saved work. If the wording changed, check `propolis list --project DIR` first.
2. Share the returned `project` and `root` UUID with collaborators. Run `propolis` with the returned `agentArgs`
   and a distinct `--agent` name, for example `propolis agent --project DIR --root UUID --agent planner`.
3. Send one JSON object per line. Check each reply for errors. The stream stays open after a failed request.
   Send `{}` to refresh, follow the relevant area's `contextRequest` and read its handoff before writing.

For one request, pipe JSON to `propolis request --project DIR --root UUID -`. With MCP, use `propolis_run`.
An explicit `root` in a request overrides `--root`.

## Leave a useful handoff

After opening the example above in a fresh investigation, send these requests in order.
Replace `@1` with the first reply's ID. IDs are local to each investigation.

```jsonl
{"op":"write","area":"Parity","role":"approach","title":"Factor the difference of squares","content":"For n = 2k+1, n² − 1 = 4k(k+1)."}
{"op":"write","role":"handoff","title":"Find the even factor","related":["@1"],"content":"By @1, we need k(k+1) to be even. Show that one of the consecutive integers k and k+1 is even."}
```

- Reuse one area per approach. Link related work with `related` and dependencies with `inputs`. Record what you tested and where it failed.
- Keep one handoff per area. State the finding, gap and next check. Use `edit` with the handoff's `id` and current `revision`.
  On conflict, reread and merge. Send `{"op":"schema","for":"edit"}` for fields.
- Use `role:"argument"` and `proves` with the root UUID for a prose proof. Reserve `kind:"proof"` for Lean. See `propolis guide` for certification examples.

Answer the user's question directly. State any remaining gaps, assumptions and what you verified.

## Developing Propolis

Use disposable fixtures. Run `./scripts/check.ps1` or add `-Full` for live Lean tests. See [Contributing](CONTRIBUTING.md).
