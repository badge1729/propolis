# Contributing to Propolis

For a bug report, share the smallest example you can reproduce in a disposable project. Keep private research, credentials, session files and databases out of issues and pull requests. Report vulnerabilities through [Security](SECURITY.md).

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

The script checks formatting, Clippy, rustdoc, release-mode Rust tests, JavaScript syntax and renderer tests. [CI](.github/workflows/ci.yml) also tests the standalone executable and installer on Linux and Windows. Linux adds live Lean checks, the [evaluation fixtures](eval/README.md), the research example and a desktop asset comparison.

Use disposable projects for tests. Lean and experiments run with your local privileges, even in memory mode.

For storage or installer changes, run `node scripts/test-migration.mjs PATH_TO_0.3.0 PATH_TO_CANDIDATE` with actual release executables. It checks migration, refusal to reopen an upgraded database with the old release, and recovery from the untouched backup.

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
```

A manual run of the [release workflow](.github/workflows/release.yml) checks the builds without publishing. To publish, the workflow requires a push to a `release/vX.Y.Z` branch. The commit must be on `main` and the version must match `Cargo.toml`. If present, `docs/releases/vX.Y.Z.md` supplies the release notes.

## Commit messages

Use a short, imperative subject with a conventional prefix such as `feat:`, `fix:`, `docs:` or `test:`. Add a scope when it clarifies the change, for example `fix(viewer): preserve the selected proof on refresh`. Put rationale and migration details in the commit body.

## Open a pull request

Explain the problem, the behavior that changed and how you verified it. See [Architecture](ARCHITECTURE.md) for where each part belongs.

- For a bug fix, add a test that reproduces the failure. Cover migration, rollback and reopening when changing storage.
- For a public interface change, update the affected schemas, [agent guide](AGENTS.md) and examples.
