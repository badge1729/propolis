---
name: propolis
description: Start or resume mathematical research when the user asks to use Propolis or continue an existing Propolis investigation.
---

Use Propolis for the entire investigation, from initial exploration through Lean verification. Work in the same investigation as your collaborators. Choose your own methods, tools and organization. Save work worth revisiting or sharing. Scratch work needs no write-up.

Use `propolis` on PATH or in `~/.local/bin`. If missing, follow the [installation guide](https://github.com/badge1729/propolis/blob/main/docs/getting-started.md#published-releases). Use `propolis guide` for the installed version’s workflow, proof examples and finalization steps.

When asked to solve a problem, continue until Lean certifies the full root statement or its negation. Explore freely. Reuse a supplied Lean target or formalize the root as soon as its meaning is clear. Check definitions, quantifiers and assumptions against the opening question. Use `propolis setup lean --project DIR` if needed. Save a named Lean proof with `proves` or `refutes` targeting the root, then send `{"op":"finalize","id":"@3","revision":1}` with the actual proof ID and revision. If blocked, leave the investigation open.

Resume a supplied investigation with `propolis agent --project DIR --root UUID --agent NAME`. Otherwise find prior work with `propolis sessions --recent` or run `propolis open "Question" --project DIR` and reuse the returned `agentArgs`. Share the same directory and root with collaborators. Run code or Lean only in trusted projects.

On Windows, respect a closed viewer. Use `uiArgs` only on request. Set `PROPOLIS_NO_UI=1` for headless runs.

Keep the agent connection open. Send one JSON object per line. Resume with the first line below. Ask for request fields only when needed.

```jsonl
{}
{"op":"schema","for":"context"}
```

Use `{"op":"search","kind":"proof"}` to find Lean names and signatures. Put a checked result's `pin` in `uses`. On edit, supply only changed fields. Each link field replaces its group. After editing a helper body, check or finalize the dependent proof directly. Compatible pins refresh together. Review changed statements and definitions explicitly.

Give documents descriptive titles. Use Markdown headings, lists, tables or fenced code where helpful. Write inline LaTeX as `$x$` and displayed equations as `$$x$$`. Reuse existing work areas when they fit. For a subarea, use a spaced slash as in `Graph theory / Packing`. Revise an existing document as the same idea develops.

Save useful findings, assumptions and limits of evidence. Check each reply. Follow `next` for pending work and reread on revision conflicts. Compare the formal target with the original question before claiming a proof. Return the verified proof and receipt paths or state the remaining gap.
