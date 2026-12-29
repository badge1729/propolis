# Developing Propolis

Use stable Rust 1.95 or newer with rustfmt, Clippy and a C compiler for bundled SQLite. CI uses Rust 1.95.0. The tests also exercise Python 3, Node.js 24, rustc and the platform shell. On Windows x64 use MSVC and the .NET Framework 4.x compiler. The Windows build embeds a precompiled desktop host. Tests verify cache recovery without opening a window. Install Elan and the version in [lean-toolchain](lean-toolchain) for live verification.

## Build locally

```sh
cargo build --locked --release --bin propolis
```

Use `target/release/propolis` (`propolis.exe` on Windows). For a local release rehearsal, pass its path to `node scripts/test-release.mjs` and `node scripts/test-install.mjs`. Both tests use temporary directories. The second replaces HTTP requests with fixtures.

## Check a change

Run from the repository root in PowerShell. [CI](.github/workflows/ci.yml) runs the default suite on Windows and the full suite on Linux.

```powershell
./scripts/check.ps1
```

The script checks formatting, denies Clippy and rustdoc warnings, runs release tests with Cargo.lock, checks the syntax of every desktop module and tests the renderer. The full run includes live Lean tests, one at a time. The handoff example also exercises a restart between two agents.

```powershell
./scripts/check.ps1 -Full
cargo run --locked --release --example handoff
```

From another shell, run the [same commands](scripts/check.ps1) directly. Use temporary projects for fixtures. Programs and Lean run with local privileges, including in memory mode. Never run destructive test cases against a research project.

## Regenerate the desktop controls

The Rust build embeds the checked-in assets. If you change the [controls or their dependencies](tools/desktop/), rebuild them from the repository root and include the bundle and license changes in the same pull request.

```sh
npm --prefix tools/desktop ci --ignore-scripts
npm --prefix tools/desktop run build
git diff -- src/ui/controls.js src/ui/third-party.txt
```

CI checks that a clean install reproduces the bundle and notices. See the [desktop guide](src/desktop/README.md) for the Windows host and WebView2 update procedure.

## Review a change

- Start with the smallest change that solves the actual problem. Keep JSON shortcuts at the [protocol boundary](src/protocol.rs), domain decisions in the [model](src/model.rs), orchestration in the [workspace](src/workspace.rs) and persistence in the [store](src/store.rs). Prefer one path for the CLI, MCP and library. This follows [Google’s guidance on design, complexity and testing](https://google.github.io/eng-practices/review/reviewer/looking-for.html).
- Keep the [agent guide](AGENTS.md), schemas and public examples consistent. Use meaningful errors, document failure modes, and run examples as tests where practical. See the [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/checklist.html).
- Put private invariants next to their implementation and exercise public workflows in [tests](tests/). For a regression, reproduce the failure and verify the fix. For storage changes, test migration, rollback and reopening. See [Rust test organization](https://doc.rust-lang.org/book/ch11-03-test-organization.html).
- Preserve the distinction between saved evidence, stale work and current verification. Run the full suite for changes affecting Lean, jobs, inputs or proof status. For desktop changes, check selection, refresh and rendering on Windows.
- Follow the [Rust Style Guide](https://doc.rust-lang.org/style-guide/) with rustfmt. Explain why each unsafe operation is valid at the call site. Keep [Clippy’s CI checks](https://doc.rust-lang.org/clippy/continuous_integration/index.html) enabled.
- Review dependency features and lockfile changes. Check [RustSec advisories](https://rustsec.org/) when updating dependencies. Keep workflow permissions minimal and pin actions by full commit as described in [GitHub’s security guidance](https://docs.github.com/en/actions/reference/security/secure-use).
- Share a minimal example with synthetic data. Keep private research, service endpoints and local database files out of issues, logs and commits. See [Security](SECURITY.md) for private reporting.
