# Does the workspace help?

This pilot compares host agents working from files with the same agents using Propolis. It runs outside the application and has no model provider or package dependencies. Use Node 24.

## Offline checks

```sh
node --test eval/*.test.mjs
node eval/latency.mjs /path/to/v0.3/propolis /path/to/candidate/propolis
node eval/latency.mjs --persistent /path/to/baseline/propolis /path/to/candidate/propolis
```

Set `PROPOLIS_EVAL_BIN` to a trusted executable to include a real restart and Lean replay in the tests. Install the repository's [pinned Lean toolchain](../lean-toolchain) first. The fixture adapter uses no model calls.

Latency measures JSON Lines round trips with 10, 100 and 1,000 unrelated notes. The default runs in memory. Add `--persistent` to include the project service and durable storage in an isolated, headless session. Both modes reuse one agent process per workspace and exclude startup and Lean elaboration.

One workspace measures an area query and a direct read. A second measures title and content changes to a document with one dependent. Each title edit must preserve the material version. Each content edit must invalidate the dependent, which the benchmark links to the new revision outside the timer. Each row reports the median and p95 of 20 runs after three warmups, plus the final response size.

## Matched agent trials

The [24 public cases](tasks.mjs) cover prose repair, Lean repair, counterexample search and recovery from an interrupted investigation. For recovery, every session starts without a transcript. The files arm receives `research.txt`, while Propolis stores the same revisions and stops its service before the agent starts. Treat these as regression cases. For a held-out study, replace the cases in a private copy with fresh tasks and keep all evaluation files outside agent access.

Before the first adapter call, the runner tries each selected task in every arm and checks that each executable preserved the problem text and any formal target. It discards these projects before starting fresh trials.

Use a trusted adapter and an isolated account or container. Both adapters and Lean submissions can execute code with local privileges. A disposable directory provides no security boundary. Keep trial metadata, raw outputs and credentials away from agents and reviewers.

Save a configuration outside the repository. The first arm is the reference. Set `checker` to one frozen Propolis executable across all arms for Lean grading. Use another binary for each ablation, changing one capability at a time.

```json
{
  "adapter": ["node", "/absolute/path/to/your-adapter.mjs"],
  "settings": {
    "model": "pinned-model-id",
    "effort": "high",
    "tools": ["shell", "lean"],
    "agents": 1,
    "maxUsd": 1,
    "timeoutMs": 120000
  },
  "arms": {
    "files": null,
    "baseline": "/absolute/path/to/v0.3/propolis",
    "candidate": "/absolute/path/to/v0.4/propolis"
  },
  "checker": "/absolute/path/to/fixed/propolis",
  "only": ["two-cubes", "roots"],
  "repeats": 2,
  "seed": 1729
}
```

Remove `only` for all 24 cases. The example requests 12 agent sessions. Each trial has an independent cap. Check the total potential cost before running. Use a fresh output directory under the ignored `target/` folder or outside this checkout.

```sh
node eval/run.mjs /path/to/config.json /path/to/new-results
node eval/score.mjs /path/to/new-results
```

### Adapter contract

The runner starts the adapter once per trial with the fresh project as its working directory. It passes one JSON object on stdin containing `settings`, `prompt`, `binary`, `root` and `tracePath`. Files trials have null binary and root. In Propolis trials the full prompt and optional Lean statement are stored together at revision 1 under the neutral title “Research question”. Use the supplied binary and root and preserve `PROPOLIS_WORKSPACE_SESSION_DIR`. Expose identical tools, credentials policy, reasoning budget and concurrency to every arm, with the measured workspace as the only difference. Disable network retrieval, cross-run memory and access to the evaluation tree. Start a fresh agent process every time.

### Measure workspace use

The trusted adapter must observe actual tool calls in the host, including shell commands, JSON Lines and MCP. Keep `tracePath` and its parent directory outside the agents' access. The evaluator trusts this adapter to run the specified executable, attribute each call and report provider usage. It cannot detect a dishonest adapter or unobserved tool paths. Never ask a model to report its own activity. Agents need no bookkeeping or minimum number of writes.

Append one JSON line to `tracePath` when each agent starts, using a unique slot from 1 to `settings.agents`. Append another for each Propolis reply or request failure during the trial. For example, a one-agent trial with a successful read might produce

```jsonl
{"agent":1}
{"agent":1,"op":"read","root":"the-returned-investigation-uuid","ok":true}
```

Use canonical operation names (`{}` means `context`). Record the actual investigation from the response, falling back to the requested root on failure. Use null for unscoped commands. A valid response with an unsuccessful mathematical check still has `ok:true`. A protocol or transport error has `ok:false`. Exclude setup, automated health checks, scoring and cleanup. Capture calls initiated by agents only.

Every agent needs a start event. Log each research execution outside the Propolis API with `{"agent":1,"location":"files","root":null}` or its Propolis equivalent with location `propolis` and the investigation UUID. Mixing locations contaminates a trial. Every treatment agent must reach the investigation. For a submitted answer the adapter must extract the final artifact directly from the assigned location and append a final location event with `sha256` equal to the lowercase SHA-256 of UTF-8 `JSON.stringify(answer)`. A read alone is incomplete. A genuine short solution needs no extra actions. Report missing or damaged traces separately from timeouts, incomplete work and contamination. Inspect these counts before interpreting any comparison.

### Return answers and usage

The adapter must enforce the settings including the dollar cap across all calls and descendants. The runner can terminate the adapter at timeout and disqualify an overrun, but cannot enforce a provider bill or supervise unrelated processes. Abort on setup failures. Emit only the following shape on stdout.

```json
{
  "answer": "Candidate argument",
  "usage": {
    "usd": 0.05, "inputTokens": 900, "outputTokens": 65,
    "cachedTokens": 100, "toolCalls": 2
  }
}
```

Use a native JSON array for witnesses, a tactic body string for Lean, prose otherwise, or null for no solution. Include all subagent spend. Optional usage fields are `checksMs` (array of feedback latencies), `recoveryTokens` and `repeatedFailures`. Missing costs on timeout make aggregate spend unavailable.

### Grading and interpretation

- Witnesses must pass independent bounded integer checks. Lean answers must pass fresh certification and export of the fixed root in a separate project.
- Give reviewers only `review.json`. History entries are the old statement, dependent deduction, independent observation and current statement, in that order. Redact identifying prose before review. A pass requires a complete correct argument for the precise question, including any requested gap analysis and the effect of changed assumptions. Set each verdict to `pass`, `fail`, `wrong-target` or `unsolved` before scoring.
- Keep `private.jsonl` and `design.json` private. They retain the pairing key, responses, usage, configuration and hashes. An adapter that cannot start aborts the run. Nonzero exits and invalid answer or usage data count as `adapter-error`. Scoring requires every planned trial.
- Score reports outcomes, costs, tokens, time to final submission, requests and errors. Setup and grading time are excluded. Timeouts retain observed activity from valid partial traces. A missing or damaged trace, contamination or an adapter error makes activity totals unavailable (`null`). Check `unmeasuredTrials` before interpreting results.
- Paired gain compares acceptance rates against the first arm, averaging across tasks. The scorer excludes a pair when either trace is unusable or a timeout occurred before every agent started and every treatment agent attempted workspace access. See `excludedPairs` for the count. Other timeouts and unsolved attempts count as unsuccessful. Costs include valid adapter reports even for unsuccessful trials. The descriptive 95% bootstrap interval resamples tasks with their matched repeats. Do not infer general mathematical gains from this small pilot.
