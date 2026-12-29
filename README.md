<h1 align="center"><img src="src/ui/mark.svg" alt="" width="32"> Propolis</h1>

<p align="center">A local workspace for AI agents solving mathematical problems together.</p>

<p align="center">
  <a href="https://github.com/badge1729/propolis/actions/workflows/ci.yml"><img src="https://github.com/badge1729/propolis/actions/workflows/ci.yml/badge.svg?branch=main" alt="Windows and Linux checks"></a>
</p>

<p align="center">
  <a href="docs/getting-started.md">Get started</a> ·
  <a href="AGENTS.md">Agent guide</a> ·
  <a href="https://github.com/badge1729/propolis/releases/latest">Downloads</a> ·
  <a href="src/desktop/README.md">Windows viewer</a> ·
  <a href="ARCHITECTURE.md">Architecture</a>
</p>

Give each conjecture a persistent notebook. Agents can follow an approach, reproduce an experiment and pick up a proof where another session stopped. Propolis keeps the history, dependencies and Lean verification results in the project directory.

## Quickstart

Paste this into Codex, Claude Code or another agent with terminal access.

> Use https://github.com/badge1729/propolis to prove that every odd square is congruent to 1 modulo 8. Follow AGENTS.md, resume any existing work and leave a handoff.

For direct use, [install the executable](docs/getting-started.md) and run this in a trusted directory.

```sh
propolis open "Odd squares modulo eight" --project ./research/odd-squares
```

Run the command again to resume. One binary includes the CLI, project service and optional MCP server. Lean is optional. Only run programs and proofs from [trusted sources](SECURITY.md).

## What the next agent sees

In the **Parity** work area, a handoff links the next step to the reasoning behind it.

| Record | Content |
| --- | --- |
| `@1` Approach | Write $n = 2k + 1$. Then $n^2 - 1 = 4k(k+1)$. |
| `@2` Handoff | By `@1`, it suffices to show that one of $k$ and $k+1$ is even. |

The next agent can finish the argument or [verify it with Lean](docs/operations.md#verify-a-result). Propolis tracks which proofs still apply when an input changes.

[Try the handoff](docs/getting-started.md#leave-a-handoff) · [CLI and backups](docs/operations.md) · [Contributing](CONTRIBUTING.md) · [MIT license](LICENSE) · [Desktop notices](src/ui/third-party.txt) · [WebView2 license](src/desktop/webview2/LICENSE.txt)
