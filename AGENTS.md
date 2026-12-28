# Working in Propolis

Use the `propolis_run` MCP tool or send one JSON object per line to `propolis agent --project DIR --agent NAME`. Start with `{}` to resume. A first write or inline program opens an investigation automatically. To name a new one explicitly, send `{"op":"write","objective":"Odd squares modulo eight"}`.

Use trusted projects only. Lean, Lake and programs execute with the local account's privileges. Memory mode discards the database when the client closes. Programs can still modify files.

## Share a conjecture

1. **Join the investigation.** Send `{}`, find the conjecture and use its `root` UUID on every request. Start a new objective only for a new question. Give each contributor a stable name with `--agent` or the `agent` field.
2. **Pick a line of inquiry.** Read the root's `areas` and follow a `contextRequest` before repeating work. Reuse the exact `area` name, such as `Parity` or `Boundary cases`. Each entry lists the number of records, up to four authors of current revisions and the most recently edited `approach` and `handoff` IDs when available. These are pointers to inspect. They convey no claim of ownership, activity or verification. If the overview is truncated, increase `budget` or follow `browseRequest`.
3. **Name and connect the work.** Give each record a short `title` that makes sense in the sidebar, such as “Consecutive products are even”. Put the argument, assumptions and caveats in `content`. Start a line with one `approach` linked to the conjecture. Connect observations, programs, statements, attempts and reviews to the work they address. Reuse that area across agents.
4. **Leave a useful handoff.** Keep one `handoff` for each line of inquiry. Write the finding, remaining obstacle and next concrete step. Link to the decisive records. Update it by ID and revision when the situation changes. Read and merge a concurrent edit before retrying. Keep independent alternatives separate.

On new records, a single distinct nonempty area among directly linked records supplies the default. Set `area` explicitly for work that spans several areas. Use `area:""` to leave a record ungrouped. To move an existing record, edit its area directly.

For readable notes use short headings, lists, **bold** labels and inline code. In prose, a local ID such as `@3` opens the corresponding document. Add a structured link as well when the connection belongs on the map. Put source in a program or Lean record, and keep raw output out of the handoff.

In a fresh investigation replace `ROOT` with its UUID and `@1` through `@3` with the returned IDs. Record the observation only after confirming the program's output.

```jsonl
{"op":"write","root":"ROOT","agent":"lead","area":"Parity","role":"approach","title":"Factor the difference of squares","content":"Write (2k+1)² − 1 as 4k(k+1). It suffices to show k(k+1) is even.","links":[{"id":"ROOT","rel":"addresses"}]}
{"op":"run","root":"ROOT","agent":"lab","title":"Test consecutive products below k = 20","related":["@1"],"python":"print([k for k in range(20) if k*(k+1)%2])"}
{"op":"write","root":"ROOT","agent":"lab","role":"observation","title":"All twenty products are even","scope":"0 ≤ k < 20","content":"The search returned no exceptions.","inputs":["@2"]}
{"op":"write","root":"ROOT","agent":"lab","area":"Parity","role":"handoff","title":"Prove parity for arbitrary k","content":"**Finding** The sample passed in @3.\n**Obstacle** A general proof is missing.\n**Next** Split on k modulo two and identify the even factor in @1.","related":["@1","@3"]}
{"op":"context","root":"ROOT","area":"Parity"}
```

Use `related` for navigation and `inputs` when a result depends on specific data. For a review use `"links":[{"rel":"reviews","id":"@3"}]`. Use the `blocks` relation to identify what an obstacle prevents. A prose observation, review or handoff never certifies a claim. For a complete linked example, send `{"op":"guide"}`.

## Everyday work

| Operation | Example |
| --- | --- |
| `context` | `{"op":"context","id":"@3","budget":4096}` |
| `search` | `{"op":"search","query":"consecutive even"}` |
| `read` | `{"op":"read","id":"@1"}` |
| `write` | `{"op":"write","area":"Parity","role":"approach","title":"Pair consecutive terms","content":"Each pair has an even factor."}` |
| `edit` | `{"op":"edit","id":"@1","revision":1,"append":"Check the endpoints."}` |
| `run` | `{"op":"run","area":"Parity","title":"Odd squares modulo eight","python":"print([n*n%8 for n in range(1,20,2)])"}` |
| `check` | `{"op":"check","area":"Addition","title":"Zero is a right identity","formal":"∀ n : Nat, n + 0 = n"}` |
| `export` | `{"op":"export","id":"@5","revision":1}` |

Use returned IDs and revisions. Include `root` with the investigation UUID in shared projects. A fresh handoff lists investigations if the project has several. Follow `pageRequest` for continuations. `read` defaults to 4,096 serialized characters. Use `detail:true` for a complete record or `field` with `offset` and `limit` for a slice of `content`, `formal`, `output`, `stderr` or `source`.

## Ideas and evidence

Prose becomes a document by default. Add a role such as `approach`, `observation`, `reference`, `handoff` or `review` when useful. A document can change roles, gain a `formal` proposition to become a statement or become a proof with `proves` and tactics. History preserves the original. Lean declarations use `lean`. Select `kind:"artifact"` for saved data.

The following requests assume a fresh project.

```jsonl
{"op":"write","area":"Primality","role":"approach","title":"Test primality of consecutive sums","content":"Are all sums of consecutive positive integers prime?"}
{"op":"run","title":"First twelve positive pairs","related":["@1"],"python":"print([n+(n+1) for n in range(1,13)])"}
{"op":"write","role":"observation","title":"Four plus five is composite","content":"The sum is 9 when n = 4.","scope":"n = 4","tag":"counterexample","inputs":["@2"]}
{"op":"edit","id":"@1","revision":1,"tag":"dead_end","related":["@3"]}
```

Use `python`, `javascript`, `rust` or `shell` to run and save code immediately. To save without executing, write a program with `language` and `content`. Rerun by ID and revision. Inputs reach the program on stdin as a JSON array. Changes to those inputs make dependent observations stale. A rerun advances the program version. Tag failed leads with `negative`, `gap`, `dead_end`, `obstruction` or `counterexample` and record their scope. Experiments supply evidence. Reviews express judgments.

## Statements and proofs

In a fresh investigation the following commands create a statement, validate it, prove it and export the checked Lean module.

```jsonl
{"op":"write","area":"Addition","title":"Zero is a right identity","formal":"∀ n : Nat, n + 0 = n"}
{"op":"check","id":"@1","revision":1}
{"op":"check","title":"Reduce addition by zero","proves":"@1","content":"intro n\nrfl","certify":true}
{"op":"export","id":"@2","revision":1}
```

- A valid proposition can still be false. A statement check reports `validation` separately from proof status. Correct mistakes with `edit`.
- Set the investigation's formal objective by editing the root UUID, or supply `objective` and `formal` together when opening it. For local definitions, write Lean documents and include their IDs in `uses` when setting the proposition. The objective preserves that exact definition chain.
- To freeze an objective deliberately, check it with `pin:true`. A successful unconditional proof or refutation also freezes it. Before pinning, compare its definitions, hypotheses and quantifiers with the intended problem. Use a separate statement to study a variation.
- Write tactics with `proves` or `refutes` and one target ID. Supply `name` for a reusable theorem, `uses` for helpers and `requires` for unresolved premises. A conditional proof establishes the implication. `discharge` applies it to checked proofs of the premises in order. The handoff suggests a request when the premises are ready.
- Use `edit` with `content` or `append` and `check:true` for feedback. For export, check the proof using `certify:true`, its ID and revision. Check the returned direction, target, `verification.root` and assumptions. A side result or implication cannot close the original objective. Recheck after a service restart.

## When needed

- Call `{"op":"schema","for":"write"}` for operation options, or `{"op":"schema"}` to discover advanced operations.
- Add links with `addLinks` and remove them with `removeLinks`, each as an array of objects with `id` and `rel`. A supplied `links` array replaces the entire list. Use `inspired_by` when an experiment motivated a proof. Review changed inputs before explicitly updating a stale pin.
- Use `history`, `read` with a revision, and `restore` with `revision` and `fromRevision`. On an edit conflict, read the latest revision first.
- Use `wait:false` for background work. Follow `next`, inspect a job with `detail:true` for exact inputs or send `cancel` with the job UUID. Re-read the subject to see what still applies.
- Browse with `search` by kind or role. Use `library` across investigations, `graph` with a layer of `research`, `proof`, `provenance` or `all`, and `events` with a `since` cursor to catch up without gaps.

## Development

Keep research data separate from fixtures. Run `./scripts/check.ps1` in PowerShell for Rust and desktop renderer checks. Run `./scripts/check.ps1 -Full` to include live Lean tests. See [Contributing](CONTRIBUTING.md) for prerequisites and individual commands.
