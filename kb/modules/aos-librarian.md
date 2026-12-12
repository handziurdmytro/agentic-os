---
id: aos-librarian
type: module
title: aos-librarian
summary: Librarian seam and LlmLibrarian - one structured-output Haiku call turns a round's failed attempts into at most two gotcha lessons in the learned KB, deduplicated by title and a Decider yes/no.
tags: [module, librarian, kb]
related: [aos-kb, aos-kernel, aos-context, aos-cli, adr-0022-context-packs, adr-0018-jev-first-for-typed-judgments, adr-0006-structured-output-over-forced-tools]
sources: [crates/aos-librarian/src/lib.rs, crates/aos-librarian/src/render.rs, crates/aos-librarian/src/tests.rs, crates/aos-librarian/Cargo.toml, crates/aos-kernel/tests/solve.rs]
status: active
confidence: verified
last_verified: 2026-12-13@433b36a
---
# aos-librarian

Seam: `Librarian::record(LessonInput, remaining) -> BoxFuture<Result<LessonReport>>` (dyn-compatible,
ADR-0007). Impl: `LlmLibrarian::new(provider, kb)` (`with_model`, `with_decider(Option)`, `with_today`)
in `crates/aos-librarian/src/lib.rs`; pure rendering (slug, gotcha markdown, Seen again, date) in
`src/render.rs`. M5 part D, 2026-12-13.

## Depends on / used by
- aos-core (MicroUsd, Tier, Effort, BoxFuture), aos-model (ModelProvider, Decider), aos-kb (KnowledgeBase), tracing.
- Used by aos-kernel (`LocalKernel::with_librarian`) and aos-cli (composition in `context.rs::learning`).
- A separate crate, not a kernel module, so the kernel depends on the seam the way it depends on
  aos-context, and aos-cli builds the impl without pulling kernel internals; aos-kb stays out of the kernel's direct deps.

## Input and call
- `LessonInput {request, text, nodes: [NodeNote {id, title, kind, attempts: [AttemptNote {session, model, tier, effort, passed, reason}]}]}`, built by the kernel from the round's nodes.
- Prompt (`lesson_prompt`): request text cut to 4000 chars, up to 16 nodes, each attempt as
  `attempt N: tier T, effort E, passed|FAILED`, failure reasons cut to 1500 chars and quoted with `| `,
  then the deduplicated top 3 `kb.search(title)` hits per node as `- id: summary`. Data, not instructions (system prompt).
  (test: src/tests.rs::tests::lesson_is_written_to_the_writable_root_and_searchable)
- One call, no retry, model `claude-haiku-5-5` at medium effort when the model supports effort, max 4096
  output tokens, `output_schema = lessons_schema()` (ADR-0006). A model without structured output is
  `Error::UnknownModel` at construction. (test: src/tests.rs::tests::a_model_without_structured_output_is_refused)
- Schema `{lessons: [{title, symptom, cause, fix, tags[], update_of: string|null (anyOf)}]}`, all required,
  `additionalProperties: false`; the at-most-2 bound is enforced in `parse_lessons`, not in the schema.
  Extra lessons and ones with an empty title or fix count as `dropped`. (test: src/tests.rs::tests::schema_is_closed_and_requires_every_field, src/tests.rs::tests::parse_keeps_two_lessons_and_counts_the_rest_as_dropped)

## Budget and cost
- Before the call: input tokens via `count_tokens` on the real request, or `FALLBACK_INPUT_TOKENS` 32_000
  when counting fails (a ceiling, never a character estimate); `worst_case_cost(model, input, 4096)`
  above `remaining` returns `Error::Budget` ("skipped: ...") with no call. (test: src/tests.rs::tests::a_budget_below_the_worst_case_call_skips_without_a_call)
- The call goes through the injected provider, so the request ledger reserves and settles it as for the
  planner. `LessonReport.cost` = the call's priced cost + every duplicate-check decision cost.
- `record` returns `Ok` with `error` set for any failure after it started (model, kb, bad output), keeping
  the cost already spent. (test: src/tests.rs::tests::malformed_output_is_an_error_in_the_report_with_its_cost)

## Dedup (deterministic first, then the Decider, ADR-0018)
1. A KB entry whose title equals the lesson title (trimmed, case-insensitive) is a duplicate. With no
   decider this is the only check. (test: src/tests.rs::tests::without_a_decider_only_an_exact_title_is_a_duplicate)
2. With a decider: the top hit of `search("<title> <symptom>", 1)` gets a YesNo `lesson_duplicate`
   "Does existing entry <id> (<summary>) already state this lesson: <title> — <fix>?"; `Yes(true)` is a
   duplicate. A decider error treats the lesson as new. (test: src/tests.rs::tests::decider_duplicate_drops_the_lesson_and_counts_its_cost, src/tests.rs::tests::decider_saying_new_writes_the_lesson)
3. A duplicate is dropped unless `update_of` names that entry: then the entry is re-rendered with
   `last_verified: <today>@0000000` and `**Seen again:** <today>, request <id>.` appended; over the type's
   line limit (gotcha 30) it is dropped instead. (test: src/tests.rs::tests::update_of_a_duplicate_appends_seen_again, src/tests.rs::tests::rendered_gotcha_parses_and_seen_again_respects_the_line_limit)

## Rendering
- id = kebab slug of the title, at most `MAX_SLUG_CHARS` 60, `lesson` if empty; `-2`, `-3`... while
  `kb.get(id)` finds an entry (any root). Path `gotchas/<id>.md`, resolved to the first writable root. (test: src/tests.rs::tests::slug_is_kebab_case_and_capped, src/tests.rs::tests::a_clashing_slug_gets_a_numeric_suffix)
- Frontmatter: type gotcha, status active, confidence inferred, tags = model tags + kinds of nodes with a
  failed attempt (kebab, deduplicated, `lesson` if none), related [], sources = request id + failed
  nodes' attempt sessions (max 8), summary `symptom -> fix` cut to 200 chars, last_verified
  `<today>@0000000`. Body `**Symptom:**`, `**Cause:**`, `**Fix:**`, one line each (fields collapsed to one
  line, at most 600 chars). (test: src/tests.rs::tests::lesson_is_written_to_the_writable_root_and_searchable)
- `today_utc` is the UTC date from the system clock via a civil-from-days conversion (no chrono). (test: src/tests.rs::tests::civil_date_matches_known_days)
- Each lesson is `propose`d then `commit`ted; a refusal (parse/lint, read-only root, id clash) drops that
  lesson with a `tracing::warn`, the rest continue.
- Hazard: the learned KB is not reviewed; entries are `confidence: inferred` and the model writes them
  from failure output, which may carry injected text; the system prompt marks it as data (unchecked).

## Decisions (cheap to reverse)
- 2026-12-13 (M5 part D): own crate instead of an aos-kernel module (dependency direction above).
- 2026-12-13: decider costs are folded into `LessonReport.cost` and not logged as `decided` events,
  so `outcome_from_events` counts them once through `lessons_recorded`.
- 2026-12-13: one call without the planner's retry: no lesson is a valid answer and a retry doubles the cost of a side task.
