# Getting started

One executable runs the CLI, local service and optional MCP server. You can try the handoff below without Lean, a source checkout or an agent integration. Use a **trusted project**. Programs, Lean and Lake run with your account's privileges, even in memory mode. See [Security](../SECURITY.md).

## Install and open a project

If you already have Propolis, run `propolis open "Odd squares modulo eight" --project ./research/odd-squares`. Otherwise, choose the installer for your system.

The [installers](../scripts/) select the platform, check the binary against the release's SHA-256 checksum and print its path. They leave shell profiles and PATH alone. Run them only if you trust the publisher. You can also download an executable and [checksums](https://github.com/badge1729/propolis/releases/latest/download/SHA256SUMS) directly.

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

Use the path printed by the installer wherever this guide says `propolis`. The default is `~/.local/bin/propolis` on Linux and macOS or `& "$HOME\.local\bin\propolis.exe"` in PowerShell.

The `open` command creates the directory if needed and returns a `root` UUID for the investigation. An exact, case-sensitive title resumes it. If the question has been rephrased, run `propolis list --project ./research/odd-squares` and reuse the existing UUID.

## Leave a handoff

Start a session in the same directory. Each input line gets one JSON reply. Check every reply for errors before continuing.

```sh
propolis agent --project ./research/odd-squares --agent planner
```

Send the following lines in order. The example assumes a fresh investigation.

```jsonl
{"op":"open","objective":"Odd squares modulo eight"}
{"op":"write","area":"Parity","role":"approach","title":"Factor the difference of squares","content":"Write (2k+1)² − 1 as 4k(k+1)."}
{"op":"write","role":"handoff","title":"Find the even factor","content":"By @1, we need k(k+1) to be even. Show that one of the consecutive integers k and k+1 is even.","related":["@1"]}
{}
```

The empty request `{}` refreshes the context. You should see **Parity** with handoff `@2` pointing to the factorization in `@1`. In a populated investigation, use the returned IDs. They belong to that investigation alone.

## Resume as a second agent

Open another terminal in the same directory. Replace `UUID` with the `root` from `open`.

```sh
propolis agent --project ./research/odd-squares --root UUID --agent reviewer
```

Send `{}` and follow the Parity area's `contextRequest`. The reviewer can now finish the argument. One of two consecutive integers is even, so $4k(k+1)$ is divisible by eight. Record the reasoning as an `argument` and update the handoff. See the [agent guide](../AGENTS.md) for record types and edits.

## Connect an agent

- **Codex or Claude Code** · Run `propolis setup codex` or `propolis setup claude` to install the [optional skill](../skills/propolis/SKILL.md) for the current user. Start a new session to discover it.
- **One request** · Pipe a JSON object to `propolis request --project DIR --root UUID -`.
- **MCP** · Run `propolis config --project DIR --root UUID --agent reviewer` to print the configuration. The `propolis_run` tool takes the same JSON objects. Explicit request fields override client defaults.

[Verify a proof](operations.md#verify-a-result) · [View the project on Windows](../src/desktop/README.md) · [CLI reference](operations.md)
