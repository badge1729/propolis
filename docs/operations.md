# Running Propolis

## CLI reference

In these commands, `DIR` is a trusted project directory and `ROOT` is an investigation UUID. Without `--project`, Propolis finds the nearest Propolis or Lean project, falling back to the current directory.

| Command | Purpose |
| --- | --- |
| `propolis open "Title" --project DIR` | Create or resume by exact title |
| `propolis update` | Verify and install the latest release alongside any active services |
| `propolis request --project DIR -` | Read a single request from stdin |
| `propolis agent --project DIR --root ROOT --agent NAME` | Send a stream of JSON requests |
| `propolis list --project DIR` | List investigations |
| `propolis status --project DIR ROOT` | Read a handoff |
| `propolis guide` | Print the workflow and examples |
| `propolis schema` | Print the request schema used by MCP |
| `propolis serve --project DIR` | Run a foreground service in environments that reap background processes |
| `propolis stop --project DIR` | Stop that service and cancel outstanding jobs |

See [Getting started](getting-started.md) for installation, agent setup and a worked example. The [Windows viewer](../src/desktop/README.md) can follow the same project.

The CLI starts a service on demand. Idle automatic services exit after 30 minutes. Reopening a project retains records and results. The [Rust library](../src/lib.rs) can own a workspace directly. A persistent `transport::Client` connects to an existing service by default. For startup from an embedding application, pass the trusted CLI path to `Client::with_autostart`.

## Verify a result

For a formal check, prepare Lean in the trusted project. This reuses an installed compiler or installs the selected toolchain via [Elan](https://github.com/leanprover/elan). Installing Elan itself needs `curl` and `tar`. Existing `lean-toolchain` pins take precedence over the [built-in default](../lean-toolchain). Build any dependencies of your Lake project first.

```sh
propolis setup lean --project DIR
propolis doctor --check --project DIR
```

The check certifies an in-memory proof about odd squares. Use `propolis demo` to see the exported Lean source. Python 3, Node.js, Rust and shell experiments require their respective runtimes. Set `PROPOLIS_PYTHON` to select an interpreter.

A finished experiment supplies evidence. A successful statement check validates the proposition's form. For a proof, inspect the target, direction, assumptions and `verification.root`. Certification replays the assembled module in a fresh process. Recheck a proof after a service restart before exporting it.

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
