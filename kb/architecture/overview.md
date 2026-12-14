---
id: overview
type: architecture
title: AOS architecture overview
summary: Map of AOS - pipeline, routing ladder, crates and seams, dev-harness mapping, milestones. Canonical text is docs/ARCHITECTURE.md.
tags: [architecture, pipeline, overview]
related: [adr-0023-mcp-client, invariants, adr-0001-modular-monolith, adr-0002-event-log-source-of-truth, adr-0004-routing-ladder]
sources: [docs/ARCHITECTURE.md, Cargo.toml, crates/aos-router/src/lib.rs::LADDER]
status: active
confidence: verified
last_verified: 2026-12-14@6f9c0cc
---
# AOS architecture overview

The canonical text is `docs/ARCHITECTURE.md`; this entry is the map to read before opening it.

- Goal: minimise **cost per verified task** at a success rate ≥ Claude Code on Opus (`evals/README.md`).
- Pipeline: intake (Haiku/low) → planner (Opus/high, or Sonnet/medium for standard requests) → per
  ready node: router (no model) → context assembler (no model, hard token budget) → executor
  (routed model, sandbox) → verifier (commands, then judge) → escalate one rung on fail / re-plan
  after two consecutive fails → integrator (merges worktrees) → librarian (Haiku).
- Ladder (ADR-0004), data in `crates/aos-router/src/lib.rs::LADDER`:
  `T0 → haiku/low → haiku/high → sonnet/low → sonnet/medium → sonnet/medium+opus advisor →
  opus/medium → opus/high → fable/high`.
- Crates and seams: one card per crate in `kb/modules/`; dependencies point toward aos-core
  (invariants I6). Edges as of M0: core ← everything; sandbox ← tools, verify; kb ← context;
  llm ← harness, verify, planner; tools, store, context ← harness; kernel ← api, cli; kernel
  depends on store, bus, router, context, harness, verify, planner. M6 part B (2026-12-14): aos-mcp
  depends on core and tools and is used only by cli (ADR-0023, not rmcp).
- Dev harness mirrors the pipeline (`docs/ARCHITECTURE.md`, last table): cards = TaskNodes,
  implementer subagents = executors, Stop hook + aos-reviewer = verifier, `kb/routing/log.jsonl` =
  router prior. In M8 AOS takes this workflow over.
- Distributed mode (M7, done 2026-12-14): the coordinator (`aos solve --distributed`) publishes
  attempts on `aos.attempts` (JetStream or in-memory bus), workers (`aos worker`) run them in
  worktrees and answer on `aos.results.<request>`, the log can be Postgres, MCP credentials sit behind
  `aos gateway`. Snapshot bases are pinned under `refs/aos/snapshots/<request>/<n>` for the request.
  Limit: same-path topology (workers see the repo at the coordinator's path). Local stack:
  `scripts/infra.sh`.
- Milestones: M0 skeleton + harness (2026-11-29) · M1 aos-llm · M2 single agent, tools, SQLite log ·
  M3 planner/kernel/verifier · M4 router/telemetry/advisor/budgets · M5 kb/librarian/context ·
  M6 MCP/capabilities/credential proxy · M7 distribution (done) · M8 self-hosting.
