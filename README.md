<p align="center"><img src="src/ui/mark.svg" alt="" width="56"></p>
<h1 align="center">Propolis</h1>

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

Give your agent the problem and a link to the guide on first use.

```text
Solve [problem] in Propolis.
Follow https://github.com/badge1729/propolis/blob/main/AGENTS.md
```

With shell and internet access, the agent can install Propolis, set up Lean and resume existing work. After that, ask **"Solve [problem] in Propolis."**

## The workspace

Agents working on the same problem share notes, experiments and proofs across sessions. Each result records which versions of earlier work it uses. When a lemma changes, Propolis flags the arguments that need review.

On Windows x64, the [desktop viewer](src/desktop/README.md) opens automatically when an agent starts work. Press **Ctrl+O** to switch projects.

[![The Windows viewer displaying a problem statement, research notes grouped by topic and results affected by revisions.](docs/images/investigation.png)](docs/images/investigation.png)

## From conjecture to paper

**Examples** · [Minor Conjectures](https://github.com/badge1729/minor-conjectures) collects conjectures solved using Propolis, each with a written argument and a Lean 4 proof.

The agent formalizes the question in [Lean 4](https://lean-lang.org/), develops the proof and writes a mathematical explanation. The proof map traces the definitions and lemmas used in the final theorem.

Propolis marks the problem resolved when Lean verifies a proof or refutation of the full formal statement. Check that the statement captures the original question and that the written argument agrees with it.

[![Proof map with the final theorem selected and its direct dependencies highlighted in amber.](docs/images/proof-map.png)](docs/images/proof-map.png)

The agent returns a **PDF** and a [publication folder](docs/operations.md#publish-a-paper) with editable Markdown and LaTeX, a standalone Lean project and a verification receipt. To reproduce the formal build, run `lake build` inside the folder.

For a [Palomar package](docs/operations.md#palomar), add **"Include a Palomar version."** It includes separate challenge and solution modules, Comparator configuration and submission metadata. Confirm authorship and licensing before sharing.

[Manual installation](docs/getting-started.md#published-releases) · [Agent integration](docs/getting-started.md#connect-an-agent) · [Security](SECURITY.md) · [Contributing](CONTRIBUTING.md) · [MIT license](LICENSE)
