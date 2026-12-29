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

> Solve this using [Propolis](https://github.com/badge1729/propolis). Follow the [agent guide](AGENTS.md), resume existing work and leave a handoff.

Propolis gives mathematical agents a shared, local record of approaches, experiments, counterexamples and Lean proofs. An agent joining tomorrow can see what worked, what failed and which step remains open.

## Quickstart

One [release binary](https://github.com/badge1729/propolis/releases/latest) runs the CLI, local service and optional MCP server. Windows x64 includes a desktop viewer. You can start without a checkout, compiler, account or MCP configuration.

If `propolis` is already installed, run this in a trusted project directory.

```sh
propolis open "Odd squares modulo eight"
```

An exact, case-sensitive title creates or resumes one investigation. The response includes its `root` UUID, current work and `agentArgs` to join it. Use `--project DIR` to choose a directory, including a new one. Without it Propolis finds the nearest Propolis or Lean project, falling back to the current directory. Use `propolis list` if the question has been rephrased.

### First install

The [installers](scripts/) select the platform, check the binary against the release's SHA-256 checksum and print its path. They leave shell profiles and PATH alone. Run them only if you trust the publisher. You can also download an executable and [checksums](https://github.com/badge1729/propolis/releases/latest/download/SHA256SUMS) directly.

**Linux and macOS** · x86-64 and ARM64

```sh
installer=$(mktemp)
curl -fsSL https://github.com/badge1729/propolis/releases/latest/download/install.sh -o "$installer" &&
p=$(sh "$installer") &&
"$p" open "Odd squares modulo eight" --project ./research/odd-squares
```

**Windows** · x64 PowerShell

```powershell
$installer = Join-Path ([IO.Path]::GetTempPath()) ("propolis-" + [guid]::NewGuid() + ".ps1")
Invoke-WebRequest -UseBasicParsing https://github.com/badge1729/propolis/releases/latest/download/install.ps1 -OutFile $installer
$p = & $installer
& $p open "Odd squares modulo eight" --project .\research\odd-squares
```

On subsequent runs, use `~/.local/bin/propolis` or `& "$HOME\.local\bin\propolis.exe"` if the directory is outside PATH. For future discovery, run `propolis setup codex` or `propolis setup claude`. Both install the [optional skill](skills/propolis/SKILL.md) for the current user. Start a new agent session to discover it.

### A first handoff

Run `propolis agent --project ./research/odd-squares --agent planner`. Send one JSON object per line. The first request opens the same investigation as the CLI example.

```jsonl
{"op":"open","objective":"Odd squares modulo eight"}
{"op":"write","area":"Parity","role":"approach","title":"Factor the difference of squares","content":"Write (2k+1)² − 1 as 4k(k+1)."}
{"op":"write","role":"handoff","title":"Find the even factor","content":"**Finding** The reduction is in @1.\n**Next** Show that one of k and k+1 is even.","related":["@1"]}
{}
```

The last response shows the next agent where to start. In the **Parity** work area, handoff `@2` points back to the factorization in `@1`. The remaining step is to show that one of two consecutive integers is even.

In an existing investigation, use returned IDs instead of assuming `@1` and `@2`. To work with several investigations, set `--root UUID` and skip the first line. Send `{}` to resume. Give collaborators distinct agent names and follow each area's `contextRequest` before repeating work.

For a single request, pipe JSON to `propolis request --project DIR --root UUID -`. The `propolis_run` MCP tool accepts the same requests. Use `propolis config --project DIR --root UUID --agent reviewer` to print its configuration. Explicit request fields override client defaults.

**Use trusted projects and agents.** Programs, Lean and Lake run with your account's privileges, even with `--memory`. See [Security](SECURITY.md).

### CLI reference

Substitute the installed executable path for `propolis` when needed. Replace `DIR` with your project directory and `ROOT` with the investigation UUID.

| Command | Purpose |
| --- | --- |
| `propolis open "Title" --project DIR` | Create or resume by exact title |
| `propolis update` | Verify and install the latest release alongside any active services |
| `propolis request --project DIR -` | Read a single request from stdin |
| `propolis list --project DIR` | List investigations |
| `propolis status --project DIR ROOT` | Read a handoff |
| `propolis guide` | Print the workflow and examples |
| `propolis serve --project DIR` | Run a foreground service in environments that reap background processes |
| `propolis stop --project DIR` | Stop that service and cancel outstanding jobs |

The CLI starts a service on demand. Idle automatic services exit after 30 minutes. Reopening a project retains records and results. The [Rust library](src/lib.rs) can own a workspace directly. A persistent `transport::Client` connects to an existing service by default. For startup from an embedding application, pass the trusted CLI path to `Client::with_autostart`.

## Verify a result

For a formal check, prepare Lean in the trusted project. This reuses an installed compiler or installs the selected toolchain via [Elan](https://github.com/leanprover/elan). Installing Elan itself needs `curl` and `tar`. Existing `lean-toolchain` pins take precedence over the [built-in default](lean-toolchain). Build any dependencies of your Lake project first.

```sh
propolis setup lean --project DIR
propolis doctor --check --project DIR
```

The check certifies an in-memory proof about odd squares. Use `demo` to see the exported Lean source. Python 3, Node.js, Rust and shell experiments require their respective runtimes. Set `PROPOLIS_PYTHON` to select an interpreter.

A finished experiment supplies evidence. A successful statement check validates the proposition's form. For a proof, inspect the target, direction, assumptions and `verification.root`. Certification replays the assembled module in a fresh process. Recheck a proof after a service restart before exporting it.

## Follow the work on Windows

Run `propolis ui --project DIR` or double-click `propolis.exe`. The viewer uses the Microsoft Edge WebView2 runtime. It needs no JavaScript or C# build tools on the user's machine.

Press **Ctrl+O** to choose an investigation. Use `--library DIR` to discover projects under a trusted directory. The desktop can follow committed updates when an agent runs in another environment. Direct database reads leave earlier proof checks historical.

Group the sidebar by **Work areas** or **Agents**. The **Workspace** map shows matching documents. **Connections** traces every direct reference of the selected card. See the [desktop guide](src/desktop/README.md) for keyboard controls and filters.

## Back up and upgrade

Use `propolis update` for a standard installation. Each running service keeps its current executable until it exits. If an older service does not recognize `open`, let active jobs finish before restarting it.

Stop the project service before copying the whole project, including `.propolis`, any `.propolis-workspace` directory, Lean source, manifests and toolchain pin. Keep the database and its objects together. Back up before opening an older Rust workspace. Schema upgrades run on first open. Restart services after replacing the binary.

### Older notebooks

Existing Rust projects, including records previously imported into SQLite, open directly. The format-1 notebook reader is retired from the service. For a one-time conversion of pre-Rust `.propolis-workspace` data, use the [0.2.0 importer](https://github.com/badge1729/propolis/tree/6fb262b871ec07860f073d6d1b9defe891106f94) on an offline **copy** of the project. Keep the original intact.

```powershell
$old = Join-Path $env:TEMP ("propolis-import-" + [guid]::NewGuid())
cargo install --git https://github.com/badge1729/propolis.git --rev 6fb262b871ec07860f073d6d1b9defe891106f94 --locked --bin propolis --root $old
$importer = Join-Path $old 'bin/propolis.exe'
$copy = '..\research\LegacyCopy'
'{"op":"import","preview":true}' | & $importer request --memory --project $copy
```

After reviewing the preview, import with the same binary and close its service before opening the copy in the new version.

```powershell
'{"op":"import"}' | & $importer request --project $copy
& $importer stop --project $copy
propolis list --project $copy
```

Archived outputs remain historical evidence. Recheck proofs in the current service before exporting them.

## Development and licensing

See [Contributing](CONTRIBUTING.md) for local and CI checks. The [handoff example](examples/handoff.rs) exercises a service restart between agents. [Architecture](ARCHITECTURE.md) describes the storage and verification model.

Propolis is distributed under the [MIT license](LICENSE). The [desktop components](src/ui/third-party.txt) and [WebView2 redistributables](src/desktop/webview2/LICENSE.txt) include their own notices.
