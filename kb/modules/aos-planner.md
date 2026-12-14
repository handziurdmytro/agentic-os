---
id: aos-planner
type: module
title: aos-planner
summary: Turns a request into a validated TaskGraph with one structured-output model call (retry once with the errors), validates deterministically, and re-plans remaining work. Seam: Planner; impl LlmPlanner.
tags: [module, planner]
related: [adr-0031-self-hosting-card-runner, adr-0024-capability-enforcement, adr-0006-structured-output-over-forced-tools, adr-0009-provider-neutral-model-seam, aos-model, aos-kernel]
sources: [crates/aos-planner/src/lib.rs, crates/aos-planner/src/repo_map.rs, crates/aos-planner/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-12-14@4d3c18f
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

## Repo map and read paths (M5 part B, 2026-12-13)
- `repo_map(workdir, max_bytes) -> RepoMap {text, total_files, listed_files}` (`src/repo_map.rs`), no model: files from `git ls-files --cached --others --exclude-standard` (fallback: a walk skipping `.git`, `target`, `node_modules`, hidden dirs), sorted; line `path (N lines)`, `.rs` files append `: fn a, struct B` for top-level `pub fn/struct/enum/trait/mod/const/type` (max 16, indented and `pub(crate)` items ignored). (test: src/repo_map.rs::tests::git_repo_lists_tracked_and_untracked_sorted_without_ignored, src/repo_map.rs::tests::non_git_dir_walk_skips_hidden_target_and_node_modules, src/repo_map.rs::tests::rust_files_list_top_level_pub_items_only)
- The cap is bytes, not tokens: the map is one prompt section and the planner prompt is not context-pack-budgeted; token counting belongs to the context assembler (M5 part C). Over the cap the listing stops at a file boundary and ends with `… N more files`; same input gives the same text. Default `DEFAULT_MAP_BYTES` = 12000. (test: src/repo_map.rs::tests::truncation_is_deterministic_and_ends_with_a_count_line)
- `PlanRequest.repo_map` (`#[serde(default)]`) goes into the user message under `Repository files:` for `plan` and `replan` (`(none)` when empty). (test: src/lib.rs::tests::planner_message_carries_the_repository_map, src/lib.rs::tests::replan_message_carries_the_repository_map)
- Each node has required `read: [paths]` in the schema (at most 8, enforced in parse) that becomes `scope.read`. (test: src/lib.rs::tests::schema_requires_read_paths, src/lib.rs::tests::read_paths_land_in_scope_and_bad_ones_are_dropped)
- `parse_plan_in(.., &MapIndex)` drops, never rejects: absolute paths, `..` components, empty or directory-like paths, duplicates, anything past 8, and paths neither listed in the map nor directly inside a directory the map shows (a root-level new file is kept). With an empty map only the safety checks apply. A missing `read` is an empty list. The count lands in `Plan.dropped_paths` (no tracing dep in this crate). A file cut by truncation is unlisted, so claims on it survive only through its directory. (test: src/repo_map.rs::tests::read_paths_drop_absolute_parent_and_unknown_dirs, src/repo_map.rs::tests::read_paths_are_capped_and_deduplicated, src/lib.rs::tests::missing_read_is_not_an_error)
- Decision 2026-12-13 (M5 part B): the map is the planner's only view of the repo; paths are validated against the map text itself so the check needs no filesystem access.

## Write globs (M6 part A, 2026-12-13, ADR-0024)
- Each node has `write: [globs]`, listed in `required` like every property (strict structured output wants all keys required; an empty list means "no restriction"), `#[serde(default)]` in the draft, so a missing key is an empty list. Parse trims, strips `./`, dedups, and checks each with `aos_core::validate_glob`; an invalid glob (absolute, `..`, `[`/`{`, ...) or more than `MAX_WRITE_GLOBS` = 8 is a plan issue, so the planner retries once with it and then fails `InvalidPlan`. Globs are not checked against the repo map (new files are expected). Unlike `read`, nothing is dropped silently. (test: src/lib.rs::tests::schema_asks_for_write_globs_and_stays_closed, src/lib.rs::tests::write_globs_land_in_scope_write, src/lib.rs::tests::invalid_or_too_many_write_globs_are_plan_errors, src/lib.rs::tests::invalid_write_glob_is_retried_with_the_error)
- ScopeOverlap is still not checked: nodes run sequentially in one workdir.

## FixedPlanner (M8 part B, 2026-12-14, ADR-0031)
- `FixedPlanner::new(graph)` returns that graph with the request id of the `PlanRequest` at cost 0 and no model call; `replan` is `Error::ReplanDisabled` unless `with_replanner(planner)` delegates it (test: src/lib.rs::fixed_tests::fixed_plan_is_free_carries_the_request_id_and_refuses_replans).

## validate
- Reports: Empty, TooManyNodes (> 8), DuplicateId, UnknownDep, Cycle (Kahn; lists the nodes left
  on a cycle or behind one), NoVerify, NoAcceptance. Unknown variants deserialize to `Unknown`.
  (test: src/lib.rs::tests::validate_reports_duplicates_unknown_deps_and_cycles)
- ScopeOverlap was dropped on 2026-12-07; write scopes exist again since M6 part A, but nodes run
  sequentially, so there is nothing to compare. Bring it back with parallel execution.
- No budget check: the graph carries none.

## Invariants
- No graph reaches the kernel without `validate`/`validate_against` (the kernel re-validates; crates/aos-kernel/src/lib.rs::Run::drive).
- Re-planning happens once per request, after a node exhausts its escalations (crates/aos-kernel/tests/solve.rs::exhausted_node_replans_once_then_fails).
