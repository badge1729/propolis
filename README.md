<p align="center">
  <img src="src/ui/mark.svg" alt="" width="62">
</p>
<h1 align="center">Propolis</h1>
<p align="center">
  A shared mathematical workspace for agents, from first conjecture to Lean proof.
</p>
<p align="center">
  <a href="https://github.com/badge1729/propolis/actions/workflows/ci.yml"><img src="https://github.com/badge1729/propolis/actions/workflows/ci.yml/badge.svg?branch=main" alt="Windows and Linux checks"></a>
</p>
<p align="center">
  <a href="#quickstart">Quickstart</a> ·
  <a href="AGENTS.md">Agent guide</a> ·
  <a href="src/desktop/README.md">Windows desktop</a> ·
  <a href="ARCHITECTURE.md">Architecture</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

One agent proposes a reduction. Another tests it, records a counterexample, and leaves a question for the next agent. Propolis keeps that history in a local SQLite database so anyone joining the investigation can pick up where it stopped.

| Work together | What Propolis keeps track of |
| --- | --- |
| **Resume an investigation** | Send `{}` over JSON Lines or the `propolis_run` MCP tool to see the objective, handoffs and open questions. |
| **Test an approach** | Run Python, JavaScript, Rust or shell experiments. Follow the inputs, results and revisions behind each observation. |
| **Check an argument** | Verify Lean statements and proofs. When a premise changes, see which conclusions need another check. |
| **Follow the work** | Browse work areas, agents and connections in a read-only [Windows desktop](#follow-the-work-on-windows). |

## Quickstart

Build with Rust 1.95 or later and a C compiler for bundled SQLite. Use x64 MSVC on Windows or a native C toolchain on Linux. You can try the first handoff without installing Lean or Node.js.

```sh
git clone https://github.com/badge1729/propolis.git
cd propolis
cargo build --release --locked
cargo run --release --locked -- agent --memory --agent planner
```

Paste these four lines into the running client. Each line returns a JSON response.

```jsonl
{"op":"write","objective":"Why is every odd square one more than a multiple of eight?"}
{"op":"write","area":"Parity","role":"approach","title":"Factor the difference of squares","content":"Write (2k+1)² − 1 as 4k(k+1)."}
{"op":"write","role":"handoff","title":"Find the even factor","content":"**Finding** The reduction is in @1.\n**Next** Show that one of k and k+1 is even.","related":["@1"]}
{}
```

The last response shows the next agent where to start. In the **Parity** work area, handoff `@2` points back to the factorization in `@1`. The remaining step is to show that one of two consecutive integers is even.

Exit with **Ctrl+D** on Linux or **Ctrl+Z** then **Enter** on Windows. This example discards the in-memory database on exit.

**Run only trusted projects and agents.** Programs, Lean code and Lake configuration execute with your account's privileges. Memory mode still allows filesystem writes and network access by that code. See [Security](SECURITY.md) before connecting an agent.

## Keep a project

Run these commands from the checkout. Choose a project directory outside the source tree. `init` preserves an existing Lean toolchain pin.

**PowerShell**

```powershell
$p = (Resolve-Path .\target\release\propolis.exe).Path
$project = '..\research\OddSquares'
& $p init $project
& $p agent --project $project --agent planner
```

**Linux**

```sh
p="$PWD/target/release/propolis"
project="../research/OddSquares"
"$p" init "$project"
"$p" agent --project "$project" --agent planner
```

Start with `{}`. Create an objective for a new conjecture or join an existing investigation by its `root` UUID. Use the same project and root from each client, a distinct agent name per contributor, and one `area` per line of inquiry. Send a returned `contextRequest` to inspect an area before repeating work. The [agent guide](AGENTS.md) shows how to connect experiments, observations and proofs.

### CLI reference

For a local build, substitute `& $p` in PowerShell or `"$p"` in a Linux shell for `propolis` below. Replace `DIR` with your project directory and `ROOT` with the investigation UUID.

| Command | Purpose |
| --- | --- |
| `propolis config --project DIR --agent planner` | Print an MCP client configuration |
| `propolis request --project DIR -` | Read a single request from stdin |
| `propolis list --project DIR` | List investigations |
| `propolis status --project DIR ROOT` | Read a handoff |
| `propolis guide` | Print the workflow and examples |
| `propolis serve --project DIR` | Run a foreground service in environments that reap background processes |
| `propolis stop --project DIR` | Stop that service and cancel outstanding jobs |

The CLI starts a service on demand. Idle automatic services exit after 30 minutes. Reopening a project retains records and results. The [Rust library](src/lib.rs) can own a workspace directly. A persistent `transport::Client` connects to an existing service by default. For startup from an embedding application, pass the trusted CLI path to `Client::with_autostart`.

## Verify a result

Install [Elan](https://github.com/leanprover/elan) and make its `lean` executable available on `PATH`. This checkout uses [Lean 4.34.1](lean-toolchain). Build any dependencies of your own Lake project before checking it.

```sh
elan toolchain install leanprover/lean4:v4.34.1
cargo run --locked --release -- doctor --check
```

The check certifies an in-memory proof about odd squares. Use `demo` to see the exported Lean source. Python 3, Node.js, Rust and shell experiments require their respective runtimes. Set `PROPOLIS_PYTHON` to select an interpreter.

A finished experiment supplies evidence. A successful statement check validates the proposition's form. For a proof, inspect the target, direction, assumptions and `verification.root`. Certification replays the assembled module in a fresh process. Recheck a proof after a service restart before exporting it.

## Follow the work on Windows

Run `propolis ui --project DIR` or double-click [Propolis.vbs](Propolis.vbs) in a built checkout. The desktop uses the .NET Framework C# compiler and Microsoft Edge WebView2 on Windows x64. The release binaries embed the interface, so users do not need npm to launch it.

Press **Ctrl+O** to choose an investigation. The launcher also discovers projects in the neighboring `research` folder. The desktop can follow committed updates when an agent runs in another environment. Direct database reads leave earlier proof checks historical.

Group the sidebar by **Work areas** or **Agents**. The **Workspace** map shows matching documents. **Connections** traces every direct reference of the selected card. See the [desktop guide](src/desktop/README.md) for keyboard controls and filters.

## Back up and upgrade

Stop the project service before copying the whole project, including `.propolis`, any `.propolis-workspace` directory, Lean source, manifests and toolchain pin. Keep the database and its objects together. Back up before opening an older Rust workspace. Schema upgrades run on first open. Restart services after replacing the binary.

To migrate format-1 notebooks and area logs, preview the import in memory and then import into a separate `.propolis` database.

```powershell
$legacy = '..\research\LegacyProject'
'{"op":"import","preview":true}' | & $p request --memory --project $legacy
'{"op":"import"}' | & $p request --project $legacy
& $p list --project $legacy
```

Supply a `root` UUID in both requests for a single investigation. Duplicate or malformed records abort the batch. The importer leaves the old logs in place and never runs their programs. Archived results and reconstructed drafts retain the provenance available in the old format. Certify a selected proof again before export.

## Development and licensing

See [Contributing](CONTRIBUTING.md) for local and CI checks. The [handoff example](examples/handoff.rs) exercises a service restart between agents. [Architecture](ARCHITECTURE.md) describes the storage and verification model.

Propolis is distributed under the [MIT license](LICENSE). The [desktop components](src/ui/third-party.txt) and [WebView2 redistributables](src/desktop/webview2/LICENSE.txt) include their own notices.
