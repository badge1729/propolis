# Getting started

One executable runs the CLI, local service and optional MCP server. Start exploring without Lean or agent integration. Resolving the conjecture requires a certified Lean proof or refutation. Use a [trusted project](../SECURITY.md). Programs, Lean and Lake run with your account's privileges, including in memory mode.

## Install and open a project

This guide covers Propolis v0.4.0. Use an installer below, [download a single executable](https://github.com/badge1729/propolis/releases/latest), or [build from source](../CONTRIBUTING.md#build-from-source). If you already have a copy, run `propolis --version` and check the [upgrade instructions](operations.md#back-up-and-upgrade) before opening an older project.

### Published releases

The [installers](../scripts/) select your platform, download the latest published binary, check it against the release's [SHA-256 checksums](https://github.com/badge1729/propolis/releases/latest/download/SHA256SUMS) and print its path. They leave shell profiles and PATH alone. Run them only if you trust the publisher.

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

The v0.4 installer reuses an identical executable and refuses to overwrite a different one. Use `propolis update` for an existing v0.4 installation. For earlier releases, [back up and upgrade](operations.md#back-up-and-upgrade) in a separate directory.

## Try a conjecture

Choose a project directory outside the source checkout. `open` creates the directory if needed and resumes an existing investigation by exact title. Then start a stream of JSON requests.

```sh
propolis open "Odd squares modulo eight" --project ./research/odd-squares
propolis agent --project ./research/odd-squares --agent planner
```

Send one line at a time and check each reply. The first request reopens the same investigation. The example assumes no prior records and a single investigation. In an existing project, use the returned IDs and skip findings already recorded.

```jsonl
{"op":"open","objective":"Odd squares modulo eight"}
{"op":"write","area":"Parity","title":"Factor the difference of squares","content":"For any integer k, (2k+1)² − 1 = 4k(k+1)."}
{"op":"write","area":"Parity","title":"One factor is even","content":"The integers k and k+1 are consecutive, so one is even. Thus 8 divides 4k(k+1), and every odd square is 1 modulo 8.","uses":[{"id":"@1","revision":1}]}
{}
```

The last line refreshes the context. In **Parity**, `@2` relies on the exact revision of `@1` that supplied the factorization. If the factorization changes, Propolis flags the deduction for review. The argument is still in prose, so the investigation stays open.

## Resolve it in Lean

[Prepare Lean](operations.md#verify-a-result) in the same project. Every odd integer has the form $2k+1$ for an integer $k$, so the statement below covers the entire question. Send these requests in the same stream. Replace `ROOT` with the returned UUID. Use the revision returned by the first write when targeting the root, then the proof ID and revision returned by the second write.

```jsonl
{"op":"write","id":"ROOT","revision":1,"formal":"∀ k : Int, (2*k+1)^2 % 8 = 1"}
{"op":"write","name":"odd_square","proves":{"id":"ROOT","revision":2},"lean":"intro k\nhave h : k*(k+1) % 2 = 0 := by\n  rw [Int.mul_emod]\n  rcases show k % 2 = 0 ∨ (k+1) % 2 = 0 by omega with hk | hk <;> simp [hk]\nrw [show (2*k+1)^2 = 4*(k*(k+1))+1 by grind]\nomega"}
{"op":"finalize","id":"@3","revision":1}
```

[`finalize`](operations.md#finalize-a-proof) certifies the proof and returns paths to `Proof.lean` and its receipt, `Proof.json`. For a false conjecture, target the same root with `refutes` and prove its negation in Lean.

## Resume as a second agent

Give each collaborator the same project path and the `root` UUID returned by `open`. Use distinct author names. If the title has changed, find the UUID with `propolis list --project ./research/odd-squares`. To locate an existing project, run `propolis sessions --recent`.

On Windows x64, double-click the executable reported by `open` or run `propolis ui`. Use **Ctrl+O** to choose a project or investigation. The [session guide](operations.md#share-a-project-service) covers isolated shells and the [upgrade instructions](operations.md#back-up-and-upgrade) explain updates and rollback.

```sh
propolis agent --project ./research/odd-squares --root UUID --agent reviewer
```

With `--root`, send `{}` to resume. For an independent review, start with `{"op":"context","id":"@2","review":true}`. Follow the input's `readRequest` to inspect the exact factorization, including the investigation, ID and revision. When you reuse a search result, pass its entire `pin`.

To amend a document, send `write` with its ID, current revision and changed fields. If another agent edited it, reread the latest revision and reconcile the changes. For pending runs or checks, [follow the job](operations.md#follow-a-job) using the returned `next` request.

## Connect an agent

- **JSON Lines** · Run `propolis agent --project DIR --root UUID --agent NAME` and keep the process open. Send one request per line, starting with `{}`.
- **One request** · Pipe a JSON object to `propolis request --project DIR --root UUID -`.
- **MCP** · Run `propolis config --project DIR --root UUID --agent reviewer` to print the configuration. The `propolis_run` tool takes the same JSON objects. Explicit request fields override client defaults.
- **Optional skills** · Run `propolis setup codex` or `propolis setup claude` to install the [agent skill](../skills/propolis/SKILL.md) for the current user. Start a new session to discover it.

[Verify a proof](operations.md#verify-a-result) · [View the project on Windows](../src/desktop/README.md) · [CLI reference](operations.md)
