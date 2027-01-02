# Contributing to Propolis

For a bug report, share the smallest example you can reproduce in a disposable project. Keep private research, credentials, session files and databases out of issues and pull requests. Review any `.prop` file before sharing it. Archives include previous revisions and program output. Report vulnerabilities through [Security](SECURITY.md).

## Build from source

Use Rust 1.95 or newer and a C compiler for bundled SQLite. Windows x64 builds also use MSVC and the .NET Framework 4.x C# compiler to embed the viewer.

Run all commands from the repository root.

```sh
cargo build --locked --release --bin propolis
```

The executable is `target/release/propolis` (`propolis.exe` on Windows). The build uses checked-in desktop assets.

## Test a change

For the default suite, install rustfmt, Clippy, Python 3 and Node.js 24. Run the following in PowerShell or use the [individual commands](scripts/check.ps1) in your shell.

```powershell
./scripts/check.ps1
```

The script checks formatting, debug tests, JavaScript syntax and renderer tests. Use `-Filter NAME` for a focused Rust library test. CI and `-Full` include Clippy and rustdoc. `-Full` runs release tests with Lean. [CI](.github/workflows/ci.yml) also tests the standalone executable and installer on Linux and Windows. Linux adds live Lean checks, the [evaluation fixtures](eval/README.md), the research example, a desktop asset comparison and a loopback viewer test.

Use disposable projects for tests. Lean and experiments run with your local privileges, even in memory mode.

Workspace compatibility starts at v0.5.0. Change the creation schema and append an upgrade step together. Exercise failed upgrades and recovery with `cargo test --locked --lib store::schema`.

Keep the [archive fixtures](tests/fixtures) immutable. Add a fixture when the [portable format](docs/prop-format.md) changes. Run `cargo test --locked --test portable` to check historical import, continued editing and round trips. A database migration alone should leave the archive version unchanged. CI pins the published v0.5.0 reader by checksum on Linux and Windows. Run `node scripts/test-compatibility.mjs PATH_TO_CURRENT PATH_TO_V050` to exercise real downgrades in an isolated installation.

### Live Lean checks

For changes to Lean, jobs, inputs or proof status, use Elan to install the [pinned toolchain](lean-toolchain). The full suite includes the [research example](examples/research.rs), which resumes an investigation after a restart, certifies a proof and exports it.

```powershell
elan toolchain install (Get-Content lean-toolchain)
./scripts/check.ps1 -Full
```

### Desktop controls

If you change the [controls or their dependencies](tools/desktop/), rebuild and include the updated bundle and license notices. See the [desktop guide](src/desktop/README.md) for viewer and WebView2 checks.

```sh
npm --prefix tools/desktop ci --ignore-scripts
npm --prefix tools/desktop run build
git diff -- src/ui/controls.js src/ui/typeset.js src/ui/third-party.txt
```

### Installers and releases

Run these checks against the local build, adding `.exe` on Windows. They use temporary directories and simulate installer downloads.

```sh
node scripts/test-release.mjs target/release/propolis
node scripts/test-install.mjs target/release/propolis
python3 scripts/package-plugin.py target/release/propolis target/plugin.zip
node scripts/test-mcp.mjs target/release/propolis target/plugin.zip
```

Pass `--lean` to `test-mcp.mjs` with Python and the pinned Lean toolchain installed to exercise experiments, certification and publication across plugin restarts.

Both packaged launch commands run with an empty PATH. Add `--hosts` with Codex and Claude Code on PATH to install the local marketplace in a temporary Codex profile, run the MCP command Codex resolves, and validate the Claude plugin manifest.

Pass `--bench` to the same command to compare CLI and MCP on separate temporary projects with Lean. The fixture resumes work, resolves a conflicting edit, searches for a helper, revises it, checks the dependent proof and publishes Lean with a receipt. Add `--paper` for a standard PDF. The report counts tool calls, recovery calls, discovery bytes and compact JSON reply bytes. Elapsed time includes a fresh client process per request. Compare repeated runs on the same machine. These are protocol measurements, not model token counts.

A manual run of the [release workflow](.github/workflows/release.yml) tests each download and installer on its native architecture, including Intel and Apple Silicon Macs. Publishing requires a push to a `release/vX.Y.Z` branch. The commit must be on `main` and the version must match `Cargo.toml`. If present, `docs/releases/vX.Y.Z.md` supplies the release notes.

## Commit messages

Use a short, imperative subject with a conventional prefix such as `feat:`, `fix:`, `docs:` or `test:`. Add a scope when it clarifies the change, for example `fix(viewer): preserve the selected proof on refresh`. Put rationale and migration details in the commit body.

## Open a pull request

Explain the problem, the behavior that changed and how you verified it. See [Architecture](ARCHITECTURE.md) for where each part belongs.

- For a bug fix, add a test that reproduces the failure. Cover migration, rollback and reopening when changing storage.
- For a public interface change, update the affected schemas, [agent guide](AGENTS.md) and examples.
