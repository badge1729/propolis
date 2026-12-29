---
name: propolis
description: Start or resume a mathematical investigation with Propolis when the user names Propolis or asks to continue work in an existing Propolis project. Record results, coordinate agents and verify Lean proofs.
---

# Propolis

Use `propolis` from PATH or `~/.local/bin/propolis` (`$HOME\.local\bin\propolis.exe` on Windows). If missing, follow the [release instructions](https://github.com/badge1729/propolis/blob/main/AGENTS.md). Use a trusted project. Programs, Lean and Lake run with local privileges.

1. Run `propolis open "Objective" --project DIR` with a stable title. This creates or resumes the exact title. If resuming a paraphrased question, check `propolis list --project DIR` first. For a known root, use `propolis status UUID --project DIR`.
2. When work exists, follow the relevant area's `contextRequest` and read its handoff before duplicating work. Share the project path and returned `root` with collaborators. Record IDs are local to that root.
3. Send one JSON object per line to `propolis agent --project DIR --root UUID --agent NAME`. Use a distinct name per contributor. For one request, pipe JSON to `propolis request --project DIR --root UUID -`. Check each JSON reply for errors. An agent stream keeps running after a failed request. If MCP is already connected, send the same requests to `propolis_run`.

```jsonl
{"op":"search","query":"parity"}
{"op":"write","area":"Parity","role":"approach","title":"Factor the difference of squares","content":"For n = 2k+1, n² − 1 = 4k(k+1)."}
```

Adapt the example to the question. Reuse existing area names. Use `related` for navigation and `inputs` for dependencies. Record experimental scope and counterexamples. Leave the finding, remaining gap and next check in a record with `role:"handoff"`. If one exists, use `edit` with its ID and current revision. Read and merge on conflict.

For a prose proof use `{"op":"write","role":"argument","proves":"ROOT","content":"..."}` with the actual root UUID. Use `role:"approach"` for an idea. Reserve `kind:"proof"` for Lean code targeting a formal proposition.

Use `propolis guide` for proof examples or send `{"op":"schema","for":"edit"}` for exact fields. Use `propolis setup lean --project DIR` when Lean is needed and installation is authorized. For a certified proof inspect the target, direction and assumptions. Answer the user's mathematical question and identify any remaining gap.
