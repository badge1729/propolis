# Getting started

One executable runs the CLI, local service and optional MCP server. You can start exploring without Lean. Use a [trusted project](../SECURITY.md). Programs, Lean and Lake run with your account's privileges, including in memory mode.

## Install and open a project

If you received an executable, use its path wherever this guide says `propolis`. Otherwise check `~/.local/bin` and PATH, use the installer below or [download a release](https://github.com/badge1729/propolis/releases/latest). For an unreleased version, [build from source](../CONTRIBUTING.md#build-from-source). Run `propolis --version` and check the [upgrade instructions](operations.md#back-up-and-upgrade) before opening an older project.

### Published releases

The [installers](../scripts/) select your platform, download the latest published binary, check it against the release's [SHA-256 checksums](https://github.com/badge1729/propolis/releases/latest/download/SHA256SUMS) and print its path. They leave shell profiles and PATH alone. Run them only if you trust the publisher.

**Linux and macOS** · x86-64 and ARM64

```sh
installer=$(mktemp)
curl -fsSL https://github.com/badge1729/propolis/releases/latest/download/install.sh -o "$installer" &&
p=$(sh "$installer") &&
"$p" --version
```

**Windows** · x64 PowerShell

```powershell
$installer = Join-Path ([IO.Path]::GetTempPath()) ("propolis-" + [guid]::NewGuid() + ".ps1")
Invoke-WebRequest -UseBasicParsing https://github.com/badge1729/propolis/releases/latest/download/install.ps1 -OutFile $installer
$p = & $installer
& $p --version
```

After installation, replace `propolis` in the commands below with `"$p"` on Linux and macOS or `& $p` in PowerShell.

The default installer and native plugin share `~/.local/bin/propolis` (`propolis.exe` on Windows). New installations track published releases. Set `PROPOLIS_AUTO_UPDATE=0` in the launching environment for offline use, or [pin a version](operations.md#back-up-and-upgrade).

The installer reuses an identical executable and preserves any different one. From v0.5.0 onward, use `propolis update`. If you have older projects, keep their original executable and [install separately](operations.md#back-up-and-upgrade) with `--install-dir DIR` or `-InstallDir DIR`.

## Try a conjecture

For shared work, [resume the supplied project and root](#resume-as-a-second-agent). For this example, choose a new directory outside the source checkout. The command creates it, opens the investigation and starts a JSON Lines stream.

```sh
propolis agent "Odd squares modulo eight" --project ./research/odd-squares --agent planner
```

Read the initial context before sending anything. An exact title match resumes existing work. The stream stays bound to the returned `root`, even in a project with several investigations. Send one line at a time and check each reply. The example assumes an empty project. In an existing project, use the returned IDs and revisions.

```jsonl
{"op":"write","area":"Parity","title":"Factor the difference of squares","content":"For any integer k, (2k+1)² − 1 = 4k(k+1)."}
{"op":"write","area":"Parity","title":"One factor is even","content":"The integers k and k+1 are consecutive, so one is even. Thus 8 divides 4k(k+1), and every odd square is 1 modulo 8.","uses":[{"id":"@1","revision":1}]}
{}
```

The last line refreshes the context. In **Parity**, `@2` relies on the exact revision of `@1` that supplied the factorization. If the factorization changes, Propolis flags the deduction for review. The argument is still in prose, so the investigation stays open.

## Resolve it in Lean

[Prepare Lean](operations.md#verify-a-result) in the same project. Check the domains, quantifiers and hypotheses in `formal` against the original question. Every odd integer has the form $2k+1$ for some integer $k$, so the statement below covers the entire question.

The first formalization of a prose question needs no extra step. If you replace it, [review the revised target](operations.md#finalize-a-proof). Only if it still expresses the original question, accept it by checking the current root revision with `pin:true`. If the investigation opened with a formal statement, only that original objective can resolve it.

Send these requests in the same stream. Replace `ROOT` with the returned UUID. In `proves`, use the revision returned when you set `formal`. Add the written proof's document ID as `paper` to the Lean proof's `finishRequest`.

```jsonl
{"op":"write","id":"ROOT","revision":1,"formal":"∀ k : Int, (2*k+1)^2 % 8 = 1"}
{"op":"write","name":"odd_square","proves":{"id":"ROOT","revision":2},"lean":"intro k\nhave h : k*(k+1) % 2 = 0 := by\n  rw [Int.mul_emod]\n  rcases show k % 2 = 0 ∨ (k+1) % 2 = 0 by omega with hk | hk <;> simp [hk]\nrw [show (2*k+1)^2 = 4*(k*(k+1))+1 by grind]\nomega"}
{"op":"write","title":"Odd squares modulo eight","content":"Every odd integer has square congruent to $1$ modulo $8$.\n\n**Proof.** Write the integer as $2k+1$. Factoring gives $(2k+1)^2-1=4k(k+1)$. One of the consecutive integers $k$ and $k+1$ is even, so the difference is divisible by $8$."}
{"op":"finalize","id":"@3","revision":1,"paper":"@4"}
```

Resolution requires a fresh Lean certificate for an unconditional proof or refutation of the full root statement. For a false conjecture, target the same root with `refutes` and prove its negation. Return `pdf` and `directory` from the [publication package](operations.md#publish-a-paper). Omit `paper` for a Lean-only export.

## Resume as a second agent

Share `executable` and `agentArgs` from the first reply. Each collaborator runs that executable with the supplied arguments and appends `--agent NAME` using a distinct name. The arguments select the same project and root. In the example below, replace `UUID` with the returned `root`.

```sh
propolis agent --project ./research/odd-squares --root UUID --agent reviewer
```

With `--root`, send `{}` to resume. For an independent review, start with `{"op":"context","id":"@2","review":true}`. Follow the input's `readRequest` to inspect the exact factorization, including the investigation, ID and revision. When you reuse a search result, pass its entire `pin`.

To amend a document, send `write` with its ID, current revision and changed fields. If another agent edited it, reread the latest revision and reconcile the changes. For pending runs or checks, [follow the job](operations.md#follow-a-job) using the returned `next` request.

To find a project, run `propolis sessions --recent`. List its investigation IDs with `propolis list --project DIR`. Run `propolis ui` to follow the work and press **Ctrl+O** to switch investigations. See the [session guide](operations.md#share-a-project-service) for isolated shells.

## Connect an agent

- **JSON Lines** · Start with a title as shown above. For an existing root, run `propolis agent --project DIR --root UUID --agent NAME` and keep the process open. Send one request per line, starting with `{}`.
- **One request** · Pipe a JSON object to `propolis request --project DIR --root UUID --agent NAME -`.
- **MCP** · [Install the shared plugin](../plugins/propolis/README.md) or run `propolis config --project DIR --root UUID --agent reviewer` to print a pinned configuration. Named tools expose common fields from the CLI schema. Run programs with `propolis_experiment`. Send complete JSON requests through `propolis_run`.
- **Optional skills** · Run `propolis setup codex` or `propolis setup claude` to install the [agent skill](../plugins/propolis/skills/propolis/SKILL.md) for the current user. Start a new session to discover it.

[Verify a proof](operations.md#verify-a-result) · [Workspace viewer](../src/desktop/README.md) · [CLI reference](operations.md)
