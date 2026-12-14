---
id: aos-context
type: module
title: aos-context
summary: PackAssembler builds the ContextPack (instructions, kb entries, scope.read files or slices) for one attempt under a hard token budget, counted by an injected TokenCounter, never estimated.
tags: [module, context]
related: [aos-kb, aos-kernel, aos-cli, adr-0022-context-packs, adr-0005-markdown-kb-tantivy, adr-0019-per-attempt-budget]
sources: [crates/aos-context/src/lib.rs, crates/aos-context/src/tests.rs, crates/aos-context/src/instructions.rs, crates/aos-context/Cargo.toml, crates/aos-context/src/lib.rs::PackAssembler, crates/aos-cli/src/context.rs::ProviderCounter]
status: active
confidence: verified
last_verified: 2026-12-14@4d3c18f
---
# aos-context

Seams: `ContextAssembler::assemble(ContextQuery {node, request_text, workdir, model}, budget)` and
`TokenCounter::count(model, text)`, both dyn-compatible (`BoxFuture`). Impl: `PackAssembler::new(kb,
counter)` — `crates/aos-context/src/lib.rs`. `ContextQuery` borrows the node for one call and is not
serialized; `ContextPack`/`ContextItem` are serde types.

## Depends on
- aos-core — TaskNode, BoxFuture
- aos-kb — `KnowledgeBase::get` / `search`
- sha2 — count cache key
- Not aos-llm: the count_tokens adapter `ProviderCounter` lives in aos-cli (see [aos-cli](aos-cli.md)).

## Project instructions (M8 part A, 2026-12-14)
Source `instructions:<relpath>`, placed before every other candidate; the kernel needs no change: the
`context_assembled` event already lists item sources, so instruction paths appear there (paths only).
- Root file: first existing of `CLAUDE.md`, `AGENTS.md`. Rules: `.claude/rules/*.md` by file name.
  Front-matter is stripped (`split_front_matter`, `paths:` as inline list, scalar or `- item` block).
- A rule applies if it has no `paths`, or any glob overlaps any `scope.write` glob or `scope.read` path
  (`globs_overlap`, segment-wise, `**` spans segments, wildcard vs wildcard counts as overlap, `{}`/`[]`
  segments always overlap) (test: src/tests.rs::tests::glob_overlap_is_conservative,
  src/tests.rs::tests::rules_are_matched_by_paths, src/tests.rs::tests::rule_without_paths_always_applies).
- Files are read only after canonicalize stays inside the canonical workdir; symlinks out are refused
  (test: src/tests.rs::tests::symlink_outside_workdir_is_refused). Cap `MAX_INSTRUCTION_BYTES` = 32 KiB
  per file, then `[truncated]` (test: src/tests.rs::tests::oversized_instruction_is_truncated).
- Tokens: same `count` cache and `render_item` blocks as other items. The root file may use the whole
  budget; rules only while the instruction total stays <= budget/2. The first rule that does not fit
  and every later one are dropped, and one item `instructions:dropped` names them (test:
  src/tests.rs::tests::instructions_never_exceed_half_the_budget_and_dropped_rules_are_noted).
- No instruction files = pack unchanged (test: src/tests.rs::tests::no_instruction_files_leave_the_pack_unchanged).
  Root and AGENTS fallback: src/tests.rs::tests::claude_md_is_included_first, agents_md_is_the_fallback.

## Candidates, in fixed render order (M5 part C, 2026-12-13)
1. KB: each `node.kb_refs` id via `get` (missing ids skipped, repeats once), then `search("<title> <goal>")`
   taking up to `KB_SEARCH_HITS` = 3 new ids. Source `kb:<id>`, text `summary\n\nbody`.
2. Files: `node.scope.read`, deduplicated and sorted by path string. Source = the path as given, text =
   `N\t<line>` per line (1-based). Files over `MAX_READ_BYTES` (4 MiB) or not UTF-8 are skipped.
- `render_item(source, text)` = `=== <source>\n<text>\n`; `ContextPack::render` = `CONTEXT_HEADER`, a
  blank line, then the items in pack order. The kernel puts this into the task text.

## Fill
- Greedy in render order: each candidate is counted as its rendered block (`render_item`) and added
  if `pack.tokens + tokens <= budget`; a candidate that does not fit is skipped and later ones are
  still tried; filling stops once `pack.tokens == budget`.
- A file that does not fit whole (or is over `MAX_WHOLE_FILE_BYTES` = 256 KiB, then never counted
  whole) is replaced by slices: lines whose identifiers intersect the goal/acceptance identifiers,
  windows of ±`SLICE_RADIUS` = 20 lines, overlapping or adjacent windows merged, each slice its own
  item `path:start-end`, counted and added only if it fits.
- Identifiers: maximal `[A-Za-z0-9_]` runs with leading digits stripped, length >= 4 (the
  `[A-Za-z_][A-Za-z0-9_]{3,}` rule) (test: src/tests.rs::tests::identifiers_follow_the_pattern).

## Invariants
- `pack.tokens` = sum of item tokens <= budget, for every budget; each item's tokens are the count of
  its rendered block (test: src/tests.rs::tests::budget_is_never_exceeded).
- Order is stable: instructions, kb refs, kb hits, files by path; the same input gives the same pack (test: src/tests.rs::tests::order_is_stable_kb_then_sorted_files).
- kb_refs come before search hits, no id twice, at most 3 hits (test: src/tests.rs::tests::kb_refs_come_before_search_hits_without_duplicates).
- An oversized file falls back to merged slices around goal identifiers (test: src/tests.rs::tests::oversized_file_falls_back_to_slices_around_goal_identifiers, src/tests.rs::tests::overlapping_windows_merge).
- Read paths: absolute, `..`, empty, directories, and symlinks resolving outside the canonical
  workdir are dropped (`resolve_read_path`) (test: src/tests.rs::tests::escaping_paths_are_rejected).
- Tokens come only from the `TokenCounter`; a counter error fails the whole assembly with
  `Error::Count`, there is no character estimate (I12) (test: src/tests.rs::tests::counter_error_is_an_error).
- Counts are cached per `(model, sha256(rendered block))` for the assembler's lifetime, so a retry or
  escalation to the same model does not recount (test: src/tests.rs::tests::count_cache_hit_avoids_recount).
- A KB error (`Error::Kb`) also fails the assembly (unchecked).

## Hazards
- Item tokens are measured one block at a time with the baseline subtracted (see aos-cli
  `ProviderCounter`), so the sum is close to, not exactly, the count of the concatenated section; the
  section header line is not in `pack.tokens`. The kernel's per-tier `attempt_input` (budget + 8_000) leaves room for it.
- Files are read when the attempt starts; the header tells the agent they may have changed since.

## Status
M5 part C done: implementation, kernel wiring, CLI composition. Not done: trimming by relevance
inside the KB, refusing a pack so the router escalates (ADR-0022 takes trim-only).
