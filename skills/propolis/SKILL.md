---
name: propolis
description: Start or resume mathematical research when the user asks to use Propolis or continue an existing Propolis investigation.
---

Work entirely in Propolis. Share one project and root with collaborators. Choose your methods. Save useful results. Scratch notes are optional.

Use the supplied executable, then check PATH and `~/.local/bin`. If missing, [install Propolis](https://github.com/badge1729/propolis/blob/main/docs/getting-started.md#published-releases). Use trusted projects. See `propolis guide` for examples.

Reuse the supplied project and root or find them with `propolis sessions --recent`. Keep the JSON Lines stream open. Give collaborators distinct `--agent NAME` values.

- By title, run `propolis agent "Question" --project DIR` and read the first reply.
- By root, run `propolis agent --root UUID --project DIR` and send

```jsonl
{}
```

For Palomar only, check `palomar.supported` in `propolis doctor --project DIR` before Lean setup. Use Palomar only on request.

Check the root formalization against the question. Prove or refute it unconditionally in Lean. Save a rigorous Markdown proof. Add its ID as `paper` to `finishRequest` or send `finalize` with proof ID, revision and `paper`. Return `pdf` and `directory`. In memory, certify and export. Report gaps.
