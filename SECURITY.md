# Security

## Reporting a problem

Use **Security → Report a vulnerability** in the GitHub repository if private reporting is available. If the button is missing, open a public issue asking for a private contact method. Leave technical details and sensitive data out of that issue. [GitHub’s private reporting guide](https://docs.github.com/en/code-security/security-advisories/guidance-on-reporting-and-writing-information-about-vulnerabilities/privately-reporting-a-security-vulnerability) describes the process.

In the private report, include the Propolis version or commit, operating system, affected interface, expected behavior, impact and the smallest reproduction using a disposable project. Remove local paths, credentials, endpoint files and unpublished work. A redacted request and response are usually more useful than a full database.

## Trust boundaries

- **Agent access is code execution access.** The JSON and MCP interfaces can run local programs, Lean metaprograms and Lake configuration. Use agents, code, projects and toolchains you trust. Use a separate account or an isolated machine when you need a security boundary.
- **Memory mode concerns storage.** Filesystem writes and network requests from programs can outlive the client. Timeouts, output limits and process cleanup are resource controls.
- **The service is local.** Keep its endpoint registry private. Avoid port forwarding, shared accounts and exposing the transport through a public proxy. Treat other processes running as your user as trusted.
- **The viewer reads research.** Use trusted project directories and libraries. The viewer can display source, diagnostics, results and names. Check screenshots, exported modules and logs before sharing them.
- **Verification has a scope.** Review the exact statement, imports, toolchain and remaining assumptions. A checked implication or a related lemma does not settle the original objective.

## Protect research data

Keep projects outside the source checkout. Exclude `.propolis`, `.propolis-workspace`, SQLite files and sidecars, cached credentials, private datasets and transcripts from published repositories. Review Git history as well as current files before making a repository public. An ignore rule only affects untracked files.

Stop the relevant project service and back up the entire project before upgrading or moving it. Keep the database, object files and toolchain pin together. Restart services after updating the program and recheck any proof you intend to export.
