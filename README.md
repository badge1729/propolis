<h1 align="center"><img src="src/ui/mark.svg" alt="" width="32"> Propolis</h1>

<p align="center"><strong>A shared workspace for mathematical research with AI agents.</strong></p>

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

Propolis keeps your math question, notes, experiments and proofs together on your computer. One agent can explore several approaches, or a team can work on different parts of the same problem. When a new session starts, an agent can see what’s been tried, which results still hold and what remains open.

Your agent does the reasoning. Propolis keeps track of how the work fits together and uses [Lean 4](https://lean-lang.org/) to check formal proofs. You can use any agent that can run shell commands or connect through the Model Context Protocol (MCP). Propolis itself needs no API key.

[![The Windows viewer shows the original question, work grouped by topic and results that need review.](docs/images/investigation.png)](docs/images/investigation.png)

## Get started

Give your agent the problem in your own words. You can use this prompt with a new or existing project.

> Use Propolis (https://github.com/badge1729/propolis) to investigate [your question]. Follow AGENTS.md and resume any existing work in [project folder]. Explain what you verified and what remains open.

To start from a terminal, [install Propolis](docs/getting-started.md#published-releases) on Linux, macOS or Windows. Replace the title and folder below with your own.

```sh
propolis open "Your research question" --project ./research
```

- **Resume** by repeating the command with the same title and folder. Use `propolis sessions --recent` to find earlier projects.
- **Collaborate** by giving [each agent](docs/getting-started.md#connect-an-agent) the same project path and the investigation ID returned as `root`.
- **Follow along** in the [Windows viewer](src/desktop/README.md). It opens automatically once per sign-in on Windows x64. Press **Ctrl+O** to switch investigations.

## See how a proof fits together

Agents can explore examples, test ideas and look for counterexamples before [setting up Lean](docs/operations.md#verify-a-result). If a result changes, Propolis shows which parts of the argument need another look.

The **proof map** is built automatically from the definitions and earlier results Lean used. Follow the arrows from top to bottom to see how the argument reaches the original question. Select a step to highlight its connections in amber.

[![A proof map from a test run. Eighteen local definitions and results lead to the highlighted theorem and the original question.](docs/images/proof-map.png)](docs/images/proof-map.png)

## What counts as solved?

Propolis marks a question resolved only when Lean verifies a complete proof or refutation of the original formal statement. Checking a few cases or proving an intermediate result leaves the question open. You still need to check that the formal statement matches the question you meant to ask.

[`propolis finalize`](docs/operations.md#finalize-a-proof) checks the assembled proof in a fresh Lean process and exports the source (`Proof.lean`) and verification receipt (`Proof.json`). Only run proofs and experiments in [trusted projects](SECURITY.md).

[Upgrade from v0.3](docs/operations.md#back-up-and-upgrade) · [Walkthrough](docs/getting-started.md#try-a-conjecture) · [Research example](examples/research.rs) · [Evaluation](eval/README.md) · [Contributing](CONTRIBUTING.md) · [MIT license](LICENSE)
