# Propolis for agents

Ask your agent to **solve a problem in Propolis** or resume an existing investigation. The plugin provides one skill and starts `propolis mcp` over local stdio. It requires no account or API key.

## Install

Download the `propolis-plugin-<platform>.zip` for your computer from [Releases](https://github.com/badge1729/propolis/releases). Extract it into its own directory and keep that directory in place. The archive contains the native executable, skill and local marketplace. No separate Propolis installation or Node.js runtime is needed.

| System | Platform |
| --- | --- |
| Windows x64 | `windows-x86_64` |
| macOS | `macos-aarch64` (Apple Silicon) or `macos-x86_64` (Intel) |
| Linux | `linux-x86_64` or `linux-aarch64` |

On macOS and Linux, use `unzip` to preserve executable permissions. No project configuration is required.

Run the commands below from the extracted directory containing `plugins/`. Keep research outside the bundle.

On first use the plugin installs its bundled runtime in `~/.local/bin` or uses the managed CLI already there. All hosts share its updates. The plugin falls back to its bundled copy if the directory is unavailable or an unmanaged executable occupies that path.

The runtime checks for releases after sessions, normally once a day. Failed checks can retry after 15 minutes. Close active sessions before a manual switch. Set `PROPOLIS_AUTO_UPDATE=0` to skip checks. Use the shared executable's `update`, `update --version X.Y.Z` or `update --rollback` for manual control. Install a newer plugin bundle for changes to host metadata or the plugin skill.

| Host | Local installation |
| --- | --- |
| Codex | `codex plugin marketplace add .` then `codex plugin add propolis@propolis` |
| Claude Code | `claude plugin marketplace add .` then `claude plugin install propolis@propolis` |
| Cursor or Grok Build Agents Window | Import the local plugin folder `plugins/propolis` or use the repository's Cursor marketplace manifest. |
| Grok Build terminal | `grok --plugin-dir ./plugins/propolis` |
| Antigravity | `agy plugin install ./plugins/propolis` |
| Other Agent Plugins clients | Import `plugins/propolis` as a portable plugin. |

Start a new task and ask “Solve [problem] in Propolis.” To resume, use the same title or ask for a list of investigations. Register the server once. Existing CLI skills and the plugin share the same instructions.

## From a source checkout

The same marketplace commands work from a checkout with a native Propolis 0.5.2 or newer on the host's PATH. Check `propolis --version` there first. If the name resolves to an older executable or npm shim, use the bundled release or an absolute command.

## Direct configuration

Run the bundled `plugins/propolis/bin/propolis` (`propolis.exe` on Windows) or a standalone executable with `config --project DIR` for a pinned stdio command and arguments. Register that command as `propolis` in your client's MCP settings. Disable any other Propolis MCP registration, including older `propolis-workspace` entries. Add `--root UUID` for a default investigation.

## Projects and permissions

If the host starts in a plugin cache or provides no recognizable project, Propolis uses `~/.local/share/propolis/workspace` in your home directory. All plugin installations under your user account share this default project. Each investigation has its own root ID and history. The project shares one Lean environment. Use a separate project for different dependencies or to keep research separate from other hosts.

An explicit `--project` takes precedence over `PROPOLIS_WORKSPACES`, followed by `CLAUDE_PROJECT_DIR` and discovery of a Propolis, Lean or Git project above the working directory. Invalid explicit paths fail instead of redirecting your work. Direct CLI use retains the current directory fallback.

To expose several trusted projects from one server, set `PROPOLIS_WORKSPACES` in its environment to existing absolute directories separated by `:` on Unix or `;` on Windows. Restart the server after changes. With multiple projects, supply the advertised `workspace` ID. Returned requests already include it. Share that ID and the investigation's `root` UUID with collaborators. Explicit `--project` and `--memory` ignore the environment list.

The host receives project paths when selecting among multiple projects, plus requested research and tool output. Only connect trusted projects and clients. Programs, Lean, Lake and publication tools can execute code with your account's permissions. Project selection controls routing and provides no sandbox. Installing the shared runtime leaves shell profiles unchanged. Update checks send no project data.

## Tools

Use `propolis_open` to start or resume by objective. Inspect work with `propolis_context`, `propolis_search` and `propolis_read`. Save revisions with `propolis_write`, test proofs with `propolis_check` and publish with `propolis_finalize`.

Run programs with `propolis_experiment` (`op=run` on the CLI). Supply both `id` and `revision` to run or check a saved record. Forward returned requests and advanced operations unchanged through `propolis_run`. Send `{"op":"schema","for":"write"}` for the complete edit schema.

Use `propolis_finalize` for Lean and a receipt. Include `paper` for a standard PDF. For Palomar, send `{"op":"schema","for":"finalize"}` through `propolis_run`, then submit the full request there with `paper`, `format: "palomar"` and `metadata`. Follow pending `next` requests through `propolis_run`. Cancelling a call stops waiting. Cancel a durable job with `{"op":"cancel","job":"JOB_ID"}`.
