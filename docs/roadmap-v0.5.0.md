# Propolis v0.5.0 checklist

[Commands and trust model](operations.md#move-a-workspace) · [Guarantees and regression tests](../ARCHITECTURE.md#portability-and-independent-checks)

## Features

- [x] **Portable workspaces (`.prop`)**

  Pack an entire project into one versioned archive that people and agents can inspect, restore and continue on another machine.

  Preserve all investigations, revision history, dependencies, experiments, verification receipts, environment specifications and publications. Exclude caches and live service state. Validate integrity before restoring, never overwrite existing work or run imported code on open, and keep imported proofs marked as historical until reverified locally.

- [x] **Installation and workspace diagnostics (`propolis doctor`)**

  Diagnose conflicting installations, permissions, service connections, Lean toolchains and missing dependencies on demand. Identify the failing component and give the smallest safe recovery step in both human-readable and machine-readable output.

- [x] **Independent verification (`propolis verify`)**

  Check an investigation, archive or publication on a clean machine. Validate the available history, dependency pins and artifact hashes. After explicit authorization to run imported code, rebuild the Lean project and replay proofs. Report what passed, failed or could not be checked separately, including the status of the original objective.

- [x] **Semantic integrity**

  Show the opening question, accepted formal statement, assumptions and final theorem together. Flag changes to definitions, domains, quantifiers and premises where detectable. Distinguish what Lean proves from the human judgment that the formalization captures the intended question.

- [x] **Lean performance**

  Measure repeated work when agents revise interconnected proofs. Reuse unchanged inputs where safe, invalidate affected results on material changes and retain fresh final certification. Compare latency and memory use before and after on large proof graphs.

- [x] **Reliability and scale testing**

  Simulate crashes, disk exhaustion, corrupt archives, interrupted updates and concurrent edits. Check that committed work survives, conflicts are visible and stale evidence cannot resolve a problem. Track latency, memory and throughput as investigations grow. Keep these tests in development and CI.

- [x] **Architecture refinement**

  Audit ownership of project state, transactions, process lifetimes and verification decisions. Consolidate duplicated logic and document where each correctness guarantee is enforced. Pair each guarantee with a regression test before removing redundant mechanisms.

- [ ] **Professional polish**

  Walk through installation, research, recovery and publication on supported platforms. Align CLI and MCP diagnostics, verify documentation examples against the executable, inspect generated papers and check the viewer for consistent styling and clear verification states.

  Windows checks cover the installer, project restart, both paper formats, archive replay and desktop renderer. Linux and macOS runs remain with CI. Palomar Comparator requires Linux with the appropriate tooling.

## Architectural rules for preserving simplicity

Keep the everyday request as simple as **“Solve [problem] in Propolis.”** No extra setup, mandatory metadata, bookkeeping, approval steps or prescribed research process for ordinary investigations.

- **One source of truth.** Restore `.prop` archives into the existing workspace engine. Keep SQLite authoritative for live research.
- **One verification pipeline.** Share proof assembly, certification and verdict rules between `check`, `finalize` and `verify`.
- **One diagnostic system.** Have `doctor` expose the same checks and recovery guidance used during normal operation.
- **No new mandatory dependencies for ordinary research.** Load specialized tools only when the requested operation needs them.
- **No new persistent services.** Reuse the project service or run one-off commands.
- **Keep agent instructions short.** Put specialized guidance in contextual replies, schemas and on-demand documentation. Expand startup instructions only when essential.
- **Avoid speculative abstractions.** Require a concrete use case or correctness guarantee for each new layer. Preserve safeguards even when they require additional code.
