---
id: aos-planner
type: module
title: aos-planner
summary: Turns a request into a validated TaskGraph with one structured-output model call (retry once with the errors), validates deterministically, and re-plans remaining work. Seam: Planner; impl LlmPlanner.
tags: [module, planner]
related: [adr-0006-structured-output-over-forced-tools, adr-0009-provider-neutral-model-seam, aos-model, aos-kernel]
sources: [crates/aos-planner/src/lib.rs, crates/aos-planner/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-12-09@abe3a1b
---
# aos-planner

Seam: `Planner` (plan, replan) returning `Plan {graph, cost}`; `validate`, `validate_against`,
`parse_plan`, `plan_schema`; impl `LlmPlanner` — `crates/aos-planner/src/lib.rs`.

## Depends on
- aos-core — TaskGraph, TaskNode, Budget
- aos-model — `ModelProvider` for the planner model; no adapter edge

## LlmPlanner (M3 slice, 2026-12-07)
- Default model `claude-opus-5-5` at effort high; a sonnet or haiku model id runs at medium. A
  model the provider does not serve is `Error::UnknownModel` at construction.
- One call with `ChatRequest.output_schema = plan_schema()` (ADR-0006: never forced tool use), no
  tools. Schema: `{nodes: [{id, title, goal, acceptance: [str], verify: [str], complexity: int,
  risk: low|medium|high, deps: [str]}]}`, `additionalProperties: false`. Bounds (1..8 nodes,
  complexity 1..5) are enforced in `parse_plan`, not in the schema, to stay inside the
  structured-output subset (inferred).
- Invalid JSON, bad fields, graph errors or a `max_tokens` stop: one retry with the previous
  answer and the error list appended; a second failure is `Error::InvalidPlan(issues)`.
  (test: src/lib.rs::tests::invalid_then_valid_retries_with_errors, src/lib.rs::tests::cycle_rejected_twice_is_typed_error)
- Nodes get `kind` from the fixed vocabulary `NODE_KINDS` (rename, bugfix, feature, parser, types, errors, refactor, concurrency, client, debug, tests, docs, config, other), required and enum-constrained in the schema; a missing or unknown kind becomes `other`, never an error (2026-12-09: the eval showed every node labelled `agent`, which made the router's kind dimension useless). Scope, kb_refs and budget stay empty. (test: src/lib.rs::tests::node_kind_comes_from_the_fixed_vocabulary)
- `replan(ReplanRequest {plan, graph, passed, failed, reason})` asks for a new graph of all
  remaining work with fresh ids; deps may name passed nodes (validated with `validate_against`
  and the old ids as external), deps on old non-passed nodes are dropped. (test: src/lib.rs::tests::replan_keeps_deps_on_passed_nodes_only)

- `PlanRequest.passed` (`#[serde(default)]`, 2026-12-09, ADR-0021): earlier passed node ids of a follow-up round; `plan` validates against them (deps allowed, reuse is a DuplicateId and retries) and `replan` adds them to its external ids. (test: src/lib.rs::tests::plan_may_depend_on_earlier_passed_nodes_but_not_reuse_their_ids)

## validate
- Reports: Empty, TooManyNodes (> 8), DuplicateId, UnknownDep, Cycle (Kahn; lists the nodes left
  on a cycle or behind one), NoVerify, NoAcceptance. Unknown variants deserialize to `Unknown`.
  (test: src/lib.rs::tests::validate_reports_duplicates_unknown_deps_and_cycles)
- ScopeOverlap was dropped on 2026-12-07: the planner schema has no write scopes and the kernel
  runs nodes sequentially, so there is nothing to compare. Bring it back with parallel execution.
- No budget check: the graph carries none.

## Invariants
- No graph reaches the kernel without `validate`/`validate_against` (the kernel re-validates; crates/aos-kernel/src/lib.rs::Run::drive).
- Re-planning happens once per request, after a node exhausts its escalations (crates/aos-kernel/tests/solve.rs::exhausted_node_replans_once_then_fails).
