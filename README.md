<h1 align="center"><img src="src/ui/mark.svg" alt="" width="32"> Propolis</h1>

<p align="center"><strong>A local mathematical research workspace for AI agents.</strong></p>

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

Propolis keeps a conjecture, competing arguments, experiments and Lean proofs together across sessions. Several agents can work on the same problem, reuse each other’s lemmas and trace a result back to the exact revisions it depends on.

Your agent handles reasoning and delegation. Propolis runs locally, stores the work and checks proofs with Lean 4. It works with agents that can run shell commands or use the Model Context Protocol (MCP). Propolis itself requires no model account or API key.

[![The Windows viewer showing the lattice counting problem, the work areas agents explored and two open statements.](docs/images/investigation.png)](docs/images/investigation.png)

## Start with a question

Give your agent a problem and a project directory.

> Use Propolis (https://github.com/badge1729/propolis) to prove that every odd square is congruent to 1 modulo 8. Follow AGENTS.md, resume any existing work in `./odd-squares` and return the verified Lean proof.

To start a project yourself, [install the executable](docs/getting-started.md#published-releases) for Linux, macOS or Windows and run

```sh
propolis open "Odd squares modulo eight" --project ./odd-squares
```

Repeat the command to resume. Give collaborators the same project path and returned `root` ID. Agents can [connect over JSON Lines or MCP](docs/getting-started.md#connect-an-agent). You can explore without Lean and [set it up](docs/operations.md#verify-a-result) when you’re ready to formalize.

On Windows x64, the [read-only viewer](src/desktop/README.md) opens once per sign-in when an agent starts work. Press **Ctrl+O** to switch investigations. Run `propolis sessions --recent` on any platform to find previous projects.

## From an experiment to a proof

In the test run shown here, agents studied how many distinct clusters of lattice points can grow from the origin along a wall. They counted small cases, developed a recurrence and formalized a proof of the resulting generating function identity in Lean.

The **proof map** follows the local definitions and lemmas Lean actually used. Read it from top to bottom. The amber arrows show which steps feed directly into the selected theorem and which question it resolves.

[![Proof map for Counting directed animals along a wall. Eighteen local dependencies lead to a certified theorem and the original objective.](docs/images/proof-map.png)](docs/images/proof-map.png)

**Revising a lemma.** Propolis flags work that depends on an outdated revision. If only proof tactics changed, agents can recheck the final theorem and refresh the affected chain in one job. Changes to statements, definitions or assumptions require review.

**Finishing the proof.** [Finalize](docs/operations.md#finalize-a-proof) replays the assembled proof in a fresh Lean process and exports `Proof.lean` with its verification receipt, `Proof.json`. An investigation is resolved only when Lean certifies the full objective or its negation with no outstanding premises.

Lean checks the formal statement. The researcher still needs to verify that it captures the original question. Run proofs and experiments only in [trusted projects](SECURITY.md).

[Upgrade from v0.3](docs/operations.md#back-up-and-upgrade) · [Walkthrough](docs/getting-started.md#try-a-conjecture) · [Research example](examples/research.rs) · [Evaluation](eval/README.md) · [Contributing](CONTRIBUTING.md) · [MIT license](LICENSE)
