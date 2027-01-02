---
name: propolis
description: Start or resume mathematical research when the user asks to use Propolis or continue an existing Propolis investigation.
---

Work entirely in Propolis. Share the project and root with collaborators. Save useful results and report gaps.

Prefer the Propolis MCP tools in a trusted project. Open by objective, or use context by root. Reuse the same workspace ID when offered. Pass the returned root and distinct agent names to collaborators. Run programs with propolis_experiment. Forward returned requests unchanged through propolis_run. Follow pending next requests until complete.

Without MCP, check the supplied executable, ~/.local/bin, then PATH. Check the installed version with --version. If missing, follow the [release installer](https://github.com/badge1729/propolis/blob/main/docs/getting-started.md#published-releases). Run `propolis agent "Question" --project DIR` or resume with `--root UUID` instead of the title. Keep the stream open. Use `propolis guide` for the active runtime’s workflow and examples.

Resume context with

```jsonl
{}
```

For Palomar only, check `palomar.supported` in `propolis doctor --project DIR` before Lean setup. Use Palomar only on request.

Check the root formalization against the question. Prove or refute it unconditionally in Lean. Save a rigorous Markdown proof. Add its ID as `paper` to `finishRequest` or send `finalize` with proof ID, revision and `paper`. Return `pdf` and `directory`. In memory, certify and export. Report gaps.
