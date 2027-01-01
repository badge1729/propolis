# Working in Propolis

Work entirely in Propolis. Share one project and root with collaborators. Choose your methods. Save useful results. Scratch notes are optional.

## Start or resume

Use the supplied executable, then check PATH and `~/.local/bin`. If missing, [install Propolis](docs/getting-started.md#published-releases). See `propolis guide` for examples. Lean, Lake and programs run with your privileges. Use trusted projects.

- Reuse the supplied project and root. Locate prior work with `propolis sessions --recent`.
- By title, run `propolis agent "Question" --project DIR --agent NAME` and read the first reply. Use `--distinct` only for a different problem.
- By root, replace the title with `--root UUID` and send `{}`. Collaborators can append `--agent NAME` to the returned `agentArgs`.
- Keep the stream or MCP connection open. Send one JSON object per line on the CLI.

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

For [Palomar](docs/operations.md#palomar) only, check `palomar.supported` in `propolis doctor --project DIR` before Lean setup. Use a compatible toolchain (tested Lean 4.36.0) and matching dependencies. Confirm attribution and licensing, and report Comparator status.

Run `propolis setup lean --project DIR` if needed. Check `formal` against the original definitions, assumptions and quantifiers. Keep variants separate. Save an unconditional named Lean proof targeting the original root with `proves` or `refutes`. Report gaps.

Save a rigorous written proof in Markdown. For the [standard package](docs/operations.md#publish-a-paper), add its ID as `paper` to `finishRequest` or send `finalize` with proof ID, revision and `paper`. Return `pdf` and `directory`. Use Palomar only on request. Omit `paper` for Lean alone. In memory, [certify and export](docs/operations.md#verify-a-result).

See [operations](docs/operations.md) for collaboration, review and recovery. Respect a closed viewer and update only on request. For source changes, follow [CONTRIBUTING.md](CONTRIBUTING.md).
