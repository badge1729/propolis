---
name: propolis
description: Start or resume mathematical research when the user asks to use Propolis or continue an existing Propolis investigation.
---

Work entirely in Propolis. Share one project and root with collaborators. Choose your methods. Save useful results. Scratch notes are optional.

Use `propolis` on PATH or in `~/.local/bin`. If missing, [install the release](https://github.com/badge1729/propolis/blob/main/docs/getting-started.md#published-releases). Use trusted projects.

Run `propolis agent "Question" --project DIR`. Reuse the supplied project and root, or find them with `propolis sessions --recent`. Keep the stream open. With `--root UUID`, resume with

```jsonl
{}
```

Formalize the original question on the root and verify the translation. Continue until Lean certifies an unconditional proof or refutation. Save a rigorous Markdown proof, add its ID as `paper` to `finishRequest`, and return `pdf` and `directory`. Use Palomar only on request. In memory, certify and export. Report any remaining gap. See `propolis guide` for examples.
