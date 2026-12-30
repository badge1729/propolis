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

## Getting started

Ask your agent **“Solve [problem] in Propolis.”** The first time, include the agent guide so it can find and install Propolis.

```text
Solve [problem] in Propolis.
Follow https://github.com/badge1729/propolis/blob/main/AGENTS.md
```

With shell and internet access, the agent can handle installation, reuse an existing project and set up Lean when needed.

## The workspace

Agents working on the same problem share notes, experiments and proofs across sessions. Each result records which versions of earlier work it uses. When a lemma changes, Propolis flags the arguments that need review.

On Windows x64, the [desktop viewer](src/desktop/README.md) opens automatically when an agent starts work. Press **Ctrl+O** to switch projects.

[![The Windows viewer displaying a problem statement, research notes grouped by topic and results affected by revisions.](docs/images/investigation.png)](docs/images/investigation.png)

## Proof verification

Propolis marks a problem resolved when [Lean 4](https://lean-lang.org/) verifies a complete proof or refutation of the formal statement. The researcher still needs to check that the statement captures the original problem.

The proof map shows how the definitions and lemmas Lean used lead to the final theorem. Agents can [export the proof](docs/operations.md#finalize-a-proof) as a Lean file with a verification receipt.

[![Proof map with the final theorem selected and its direct dependencies highlighted in amber.](docs/images/proof-map.png)](docs/images/proof-map.png)

[Manual installation](docs/getting-started.md#published-releases) · [Agent integration](docs/getting-started.md#connect-an-agent) · [Security](SECURITY.md) · [Contributing](CONTRIBUTING.md) · [MIT license](LICENSE)
