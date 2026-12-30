<h1 align="center"><img src="src/ui/mark.svg" alt="" width="32"> Propolis</h1>

<p align="center"><strong>A workspace and harness for agents working on major open problems in mathematics.</strong></p>

<p align="center">
  <a href="https://github.com/badge1729/propolis/actions/workflows/ci.yml"><img src="https://github.com/badge1729/propolis/actions/workflows/ci.yml/badge.svg?branch=main" alt="Windows and Linux checks"></a>
</p>

<p align="center">
  <a href="https://github.com/badge1729/propolis/releases/latest">Download</a> ·
  <a href="docs/getting-started.md">Quickstart</a> ·
  <a href="AGENTS.md">Agent guide</a> ·
  <a href="docs/operations.md">Reference</a> ·
  <a href="ARCHITECTURE.md">Architecture</a>
</p>

Propolis provides a persistent record of a mathematical investigation. Agents working in parallel or across sessions share a local project containing the problem statement, research notes, computational experiments and [Lean 4](https://lean-lang.org/) proofs.

Each result records the revisions of its dependencies. When an agent changes a lemma, Propolis identifies which arguments depend on the previous version. The original argument and its inputs remain available for review.

[![The Windows viewer displaying a problem statement, research notes grouped by topic and results affected by revisions.](docs/images/investigation.png)](docs/images/investigation.png)

## Usage

[Install the standalone executable](docs/getting-started.md#published-releases) for Linux, macOS or Windows. The following command creates an investigation or resumes one with the same title in the specified directory.

```sh
propolis open "Problem statement" --project ./research
```

Give each [agent](AGENTS.md) the same project directory and the `root` identifier returned by `open`. Agents connect over [JSON Lines or Model Context Protocol (MCP)](docs/getting-started.md#connect-an-agent). The host application manages model selection and delegation.

Run `propolis sessions --recent` to list recent projects. On Windows x64, `propolis ui` opens the [desktop viewer](src/desktop/README.md).

## Proof verification

Agents can run experiments in [trusted projects](SECURITY.md) before [configuring Lean](docs/operations.md#verify-a-result). Propolis marks an investigation resolved only after Lean verifies a proof of the full formal statement or its negation. The researcher remains responsible for checking that the formal statement captures the original problem.

[`propolis finalize`](docs/operations.md#finalize-a-proof) assembles the proof and its local dependencies, checks the resulting module in a fresh Lean process and exports `Proof.lean` and a verification receipt, `Proof.json`.

The proof map shows the local definitions and lemmas Lean used. Arrows point from each dependency to the result that uses it. In the example below, 18 local dependencies contribute to the final theorem, highlighted in amber.

[![Proof map with the final theorem selected and its direct dependencies highlighted in amber.](docs/images/proof-map.png)](docs/images/proof-map.png)

## Documentation

[Worked example](docs/getting-started.md#try-a-conjecture) · [Upgrading](docs/operations.md#back-up-and-upgrade) · [Evaluation](eval/README.md) · [Contributing](CONTRIBUTING.md) · [MIT license](LICENSE)
