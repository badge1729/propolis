# Working in Propolis

Work entirely in Propolis. Share one project and root with collaborators. Choose your methods. Save useful results. Scratch notes are optional.

## Start or resume

Use `propolis` on PATH or in `~/.local/bin`. If missing, [install the release](docs/getting-started.md#published-releases). Check `propolis guide` for the installed version. Use trusted projects. Lean, Lake and programs run with your privileges.

- Reuse the supplied project and root. Locate prior work with `propolis sessions --recent`.
- Run `propolis agent "Question" --project DIR --agent NAME`. Use `--distinct` only for a different problem.
- To resume, use the returned `agentArgs` or replace the title with `--root UUID`. Keep the stream or MCP connection open. Send one JSON object per line. Request context with `{}` if none arrived.

```jsonl
{}
{"op":"search","kind":"proof"}
```

## Research

Use descriptive titles, Markdown, `$x$` and `$$x$$`. Revise existing documents and reuse work areas. Nest with `Area / Subarea`.

Use `context` for dependencies and `search` for helpers. Cite their pins in `uses` and call Lean helpers by name. Use `related` for background, `requires` for premises and `inputs` for program data.

Edit with `write`, ID and current revision. Send changed fields only. Each link field replaces its group. Reread before retrying failed writes. After tactic edits, recheck the dependent proof directly. Review statement and definition changes explicitly.

Use `scratch:true` for trial checks and runs. Follow `next` for pending jobs. Record the tested scope of experiments.

## Finish

Formalize the original question on the root. Obtain an unconditional Lean proof or refutation. Save a rigorous Markdown proof. In persistent projects, add its ID as paper to finishRequest and return pdf and directory. Use Palomar only on request. Report any remaining gap.

Run `propolis setup lean --project DIR` if needed. Check `formal` against the original definitions, assumptions and quantifiers. Keep variants separate. Save a named Lean proof targeting the root with `proves` or `refutes` and discharge every premise.

For the [standard package](docs/operations.md#publish-a-paper), add `"paper":"@4"` using the actual manuscript ID. For Lean alone, send the request unchanged. In memory, [certify and export](docs/operations.md#verify-a-result). For [Palomar](docs/operations.md#palomar), check `propolis doctor` before starting (tested Lean 4.36.0), confirm attribution and licensing, and report Comparator status.

See [operations](docs/operations.md) for collaboration, review and recovery. Respect a closed viewer and update only on request. For source changes, follow [CONTRIBUTING.md](CONTRIBUTING.md).
