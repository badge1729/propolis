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

Give your agent the problem and the [agent guide](AGENTS.md). For an existing investigation, include the executable path, project directory and root UUID.

```text
Solve [problem] in Propolis.
Follow https://github.com/badge1729/propolis/blob/main/AGENTS.md
```

If needed, an agent with shell and internet access can [install Propolis](docs/getting-started.md#published-releases) and set up Lean.

For repeated use, download the plugin ZIP for your platform from [Releases](https://github.com/badge1729/propolis/releases) and [install it](plugins/propolis/README.md) in Codex, Claude Code, Cursor, Grok Build or Antigravity. Ask “Solve [problem] in Propolis.” The plugin uses your project when available and provides a personal workspace otherwise.

## The workspace

[Give each collaborator a distinct name](docs/getting-started.md#resume-as-a-second-agent) with `--agent NAME`. Agents on the same project and root share notes, experiments and proofs across sessions. When a lemma changes, Propolis flags the arguments that rely on the earlier version.

Run `propolis ui` to [follow the work](src/desktop/README.md). Home lists active and saved investigations. On macOS and Linux it opens in your browser. On Windows x64 the viewer opens automatically when the first agent uses a persistent investigation after sign-in.

[![The written proof of Vieta descent on the Markov surface, alongside its statements and checked lemmas.](docs/images/investigation.png)](docs/images/investigation.png)

**Try this workspace.** Download [markov-descent.prop](docs/markov-descent.prop) and choose **Import .prop** on Home. The example follows a classical descent argument from the quadratic factorization to a proof in Lean.

## From conjecture to paper

**Examples** · [Minor Conjectures](https://github.com/badge1729/minor-conjectures) collects conjectures solved using Propolis, each with a written argument and a Lean 4 proof.

The agent formalizes the question in [Lean 4](https://lean-lang.org/), develops the proof and writes a mathematical explanation. The proof map traces the definitions and lemmas used in the final theorem.

Resolution requires a [fresh Lean certificate](docs/operations.md#finalize-a-proof) for an unconditional proof or refutation of the full root statement. Check that the formal statement captures the original question and that the written argument agrees with it.

[![Five Lean lemmas feed into the certified Markov descent theorem. Amber arrows highlight its direct dependencies and the objective it proves.](docs/images/proof-map.png)](docs/images/proof-map.png)

The agent returns a **PDF** and a [publication folder](docs/operations.md#publish-a-paper) with editable Markdown and LaTeX, a standalone Lean project and a verification receipt. To reproduce the formal build, run `lake build` inside the folder.

For a [Palomar package](docs/operations.md#palomar), add **"Include a Palomar version."** Check `palomar.supported` in `propolis doctor --project DIR` before Lean setup. Use a compatible toolchain (tested with Lean 4.36.0) and matching dependencies. The package includes challenge and solution modules, Comparator configuration and submission metadata. Confirm authorship and licensing before sharing.

## Move or review a project

Export the whole project from Home or run `propolis pack -o research.prop`. The [archive](docs/prop-format.md) includes **private research history** and files in `propolis-assets/`. Inspect it before sharing.

```sh
propolis inspect research.prop
propolis restore research.prop new-folder
```

`propolis verify PATH` checks a project, archive or paper without executing its code. Imported results remain historical until [replayed](docs/operations.md#independent-verification). Workspace compatibility starts with [v0.5.0](docs/releases/v0.5.0.md).

[Manual installation](docs/getting-started.md#published-releases) · [Agent integration](docs/getting-started.md#connect-an-agent) · [Security](SECURITY.md) · [Contributing](CONTRIBUTING.md) · [MIT license](LICENSE)
