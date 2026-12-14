---
id: adr-0022-context-packs
type: adr
title: Context packs per attempt under per-tier token budgets
summary: Each attempt gets a context pack (kb entries, then scope.read files or slices) counted with count_tokens under a per-tier budget, placed before the node text; failure = no pack, never an estimate.
tags: [decision, context, aos-context, aos-kernel, aos-cli, tokens]
related: [aos-librarian, aos-context, aos-kernel, aos-cli, aos-kb, aos-core, adr-0019-per-attempt-budget, adr-0005-markdown-kb-tantivy, adr-0021-request-follow-ups]
sources: [crates/aos-context/src/lib.rs::PackAssembler, crates/aos-kernel/src/lib.rs::ContextBudgets, crates/aos-kernel/src/lib.rs::task_text, crates/aos-cli/src/context.rs::ProviderCounter, crates/aos-cli/src/context.rs::open_kb, crates/aos-core/src/event.rs::EventKind, crates/aos-kernel/tests/solve.rs::context_assembled_is_logged_per_attempt_with_the_tier_budget]
status: active
confidence: verified
last_verified: 2026-12-13@1af67c5
decision: proposed
---
# ADR-0022: Context packs per attempt under per-tier token budgets

Date: 2026-12-13 · Decision: proposed, awaiting the owner · Deciders: owner, M5 part C

## Context
Until M5 part C an attempt's task text held only the request, the node and its verify commands; the
agent spent turns (and money) rediscovering files the planner had already named in `scope.read` and
facts already in a knowledge base. The planner now emits per-node read paths (M5 part B). Context
must stay bounded: input tokens are paid on every turn of the attempt.

## Decision
1. Before every attempt (first rung, escalations, re-planned nodes, follow-up rounds) the kernel asks
   `KernelDeps.context` (`Option<Arc<dyn ContextAssembler>>`) for a pack and logs
   `context_assembled {items: [{source, tokens}], tokens, budget, error}` on the node, after
   `node_routed` and before the attempt session starts.
2. Budgets by executor tier, in tokens: haiku 8_000, sonnet 16_000, opus 24_000, fable 32_000
   (`SolveOpts.context_budgets`, `CONTEXT_BUDGET_*`). An advisor does not change the budget.
3. Render position: the section `Context (read-only excerpts gathered for this node; files may have
   changed since):` goes after the overall request and before the node-specific text (node id, goal,
   acceptance, verify, previous verdict), items in pack order, each headed `=== <source>`. Request
   first keeps the request prefix identical across nodes; the pack precedes what changes per attempt.
4. Candidates and order: kb_refs, then up to 3 search hits over title + goal, then `scope.read` files
   sorted by path. Greedy fill in that order. A file that does not fit whole is trimmed to slices of
   ±20 lines around goal/acceptance identifiers, each added only if it fits. No relevance ranking
   beyond this.
5. Tokens are measured with count_tokens only. The adapter counts one item as a single user message
   and subtracts a per-model baseline (the message `-`), measured once and cached, so items add up.
   Any count failure fails the pack: the event carries the error and the attempt runs without
   context. Never estimate from characters (I12).
6. KB: `<workdir>/kb` read-only if it exists and parses (otherwise logged and ignored) plus a
   writable learned KB in the AOS state directory, `<state_dir>/kb/<project-key>`, created on demand,
   where project-key = sanitized basename of the canonical workdir + `-` + first 8 hex of sha256 of
   the canonical path. The state dir is the event db's directory. AOS never writes into the repo's kb.
7. The worst-case input of an attempt is per-tier input: `attempt_input(opts, tier)` = max(`attempt_input_tokens` 20_000, tier context budget + `CONTEXT_INPUT_OVERHEAD` 8_000), or just 20_000 when the tier budget is 0, giving haiku 20k, sonnet 24k, opus 32k, fable 40k. The 20_000 default stays.
8. `aos solve --no-context` and `context: false` in the solve/follow-up API bodies turn packs off for
   A/B evals.
9. Librarian lessons (added 2026-12-13, M5 part D): where — gotcha entries in the writable learned KB
   of item 6 only, written by `aos_librarian::LlmLibrarian` (one Haiku structured-output call, at most
   two lessons); when — at the end of a solve or follow-up round that ended verified or failed and had
   a failed attempt, never on cancel or budget stops, and only if its worst-case call fits the request
   remainder; its cost counts toward the request and it never changes the outcome; dedup — exact
   title first, then a Decider yes/no (Jev first, ADR-0018) against the top search hit; a duplicate is
   dropped or, when the model names it in `update_of`, gets a dated "Seen again" line. Off with
   `--no-context`, `--no-librarian` or `librarian: false`.

## Amendment 2026-12-14 (M8 part A): project instructions
Packs open with the workdir's own rules so AOS obeys the repo it works on (including itself): the root
`CLAUDE.md` (else `AGENTS.md`) plus `.claude/rules/*.md` whose `paths:` globs overlap the node's
scope, ahead of kb_refs and search hits (item 4 order becomes instructions, kb_refs, hits, files).
They are capped at half the budget (root file exempt from the cap, rules dropped by path order with a
note item), read only inside the workdir, 32 KiB per file. The `context_assembled` items list them as
`instructions:<path>`. Details: aos-context module card.

## Consequences
- Cheap rungs start with the files they need; the eval can compare cost per verified task with and
  without (`--no-context`).
- Each attempt pays a few count_tokens calls (free, rate-limited) unless cached.
- Higher worst-case single-call bound: a tight request budget skips rungs earlier (ADR-0019 item 6).
- A learned KB per project outlives the repo checkout and is not reviewed in the repo.

## Alternatives considered
- Refuse a pack that does not fit so the router escalates: costs a rung for a context problem; trim
  instead.
- Estimate tokens from characters when counting fails: breaks I12 and the hard budget.
- A learned KB inside the repo: writes into the user's tree and its git history.
- Context after the node text: the per-attempt part would sit before the shared excerpts.

## Revisit when
- The eval shows packs not paying for themselves on a tier, or slices missing the code that mattered.
- count_tokens rate limits slow attempts noticeably.
- Nodes run in parallel and the kb or count cache is shared across them.
