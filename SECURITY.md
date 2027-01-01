# Security

## Reporting a problem

Use **Security → Report a vulnerability** in the GitHub repository if private reporting is available. If the button is missing, open a public issue asking for a private contact method. Leave technical details and sensitive data out of that issue. [GitHub’s private reporting guide](https://docs.github.com/en/code-security/security-advisories/guidance-on-reporting-and-writing-information-about-vulnerabilities/privately-reporting-a-security-vulnerability) describes the process.

In the private report, include the Propolis version or commit, operating system, affected interface, expected behavior, impact and the smallest reproduction using a disposable project. Remove local paths, credentials, session files and unpublished work. A redacted request and response are usually more useful than a full database.

## Trust boundaries

- **Agent access is code execution access.** The JSON and MCP interfaces can run local programs, Lean metaprograms and Lake configuration. Use agents, code, projects and toolchains you trust. Use a separate account or an isolated machine when you need a security boundary.
- **Memory mode concerns storage.** Filesystem writes and network requests from programs can outlive the client. Timeouts, output limits and process cleanup are resource controls.
- **Session directory permissions control access.** Requests and replies can contain source code and unpublished results. The current transport sends them over local streams. Older releases may leave temporary messages after a crash. Keep the [session directory](docs/operations.md#share-a-project-service) private to your account and outside synced folders. Windows clients share an owner-only directory under `.propolis`. Exclude it from sync and never restore session files from a backup. The private project index stores local paths. Propolis trusts processes running as your user.
- **Install in a trusted directory.** Keep the executable, project index, previous executable and rollback receipt under your control. The updater checks release checksums. Offline rollback verifies both binaries against a local receipt. For releases with GitHub attestations, you can also verify a downloaded asset with `gh attestation verify FILE -R badge1729/propolis`.
- **The viewer reads research.** Use trusted project directories and libraries. The viewer can display source, diagnostics, results and names. On macOS and Linux the viewer uses a temporary loopback address. Anyone with the launch link and access to that listener can view your research. Keep the link private and stop the viewer with Ctrl+C when done. Check screenshots, exported modules and logs before sharing them.
- **Verification has a scope.** Review the exact statement, imports, toolchain and remaining assumptions. A checked implication or a related lemma does not settle the original objective.

## Protect research data

Keep projects outside the source checkout. Exclude `.propolis`, `.propolis-workspace`, SQLite files and sidecars, cached credentials, private datasets and transcripts from published repositories. Review Git history as well as current files before making a repository public. An ignore rule only affects untracked files.

Stop the project service before copying or moving its files. Keep the database, object files and toolchain pin together. Back up the project before a schema upgrade. [Executable rollback](docs/operations.md#back-up-and-upgrade) does not undo database migrations. Recheck any proof you intend to export after a service restart.

## Portable research

Treat a `.prop` file as private project source. It can contain discarded approaches, program output and earlier revisions. Publish the paper folder when readers only need the finished result. SHA-256 detects inconsistency with the supplied manifest. Anyone who can replace the archive can also replace its manifest.

Use `inspect` or offline `verify` before deciding whether to trust a project. Restoring does not grant execution privileges to the archive. Subsequent research, builds and `verify --trust` can execute code with your privileges. A temporary build directory provides a clean build, not a sandbox.
