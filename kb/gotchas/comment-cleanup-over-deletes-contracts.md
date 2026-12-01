---
id: comment-cleanup-over-deletes-contracts
type: gotcha
title: Comment-cleanup cards on sonnet/low delete contracts and write wrong (test:) citations
summary: A sonnet/low comment-cleanup card deleted terse contracts and cited tests that do not pin the claim; briefs say keep terse contracts and cite a test only after reading it.
tags: [gotcha, planner, comments, routing, cards]
related: [adr-0016-comments-for-agents, comment-lint-blind-spots, aos-core, aos-model]
sources: [tasks/T-0055.json, tasks/reports/T-0055.md, tasks/T-0056.json, tasks/reports/T-0056.md, tasks/T-0067.json, tasks/reports/T-0067.md, scripts/comment-lint.sh, crates/aos-llm/src/transport.rs]
status: active
confidence: verified
last_verified: 2026-12-01@0b6743a
---
**Symptom:** T-0055 attempt 1 (sonnet/low) deleted doc contracts and wrote `(unchecked)` on claims
that tests pin. T-0056 failed attempts 1-3 (sonnet/low, opus/low, opus/low) the same way; attempt 4
(haiku/high, via T-0067) passed. `comment-lint.sh --same-code` was green in every attempt.

**Cause:** the old brief said "search across crates before writing (unchecked)". A cheap model deleted
`///` as restatement. Opus missed claims that a test in another crate or a `#[path]` file pinned, so
the failures came from the rule, not the tier. Owner decision 2026-12-01 redefined `(unchecked)` as
"no test cited", not proof of absence.

**Fix:** every comment-cleanup brief must say: "when in doubt keep a terse contract. Cite a test only
after reading it and confirming it exercises the claim on a real implementation; otherwise write
`(unchecked)`."

**Test lookup:** a test may sit outside `tests/` and `mod tests`, e.g. crates/aos-llm/src/transport_tests.rs
via `#[path]` in transport.rs. Check `#[path]` includes before citing; an unfound test is `(unchecked)`.

**Detect earlier:** the reviewer counts `///` before and after and justifies each deletion. Each
`(test: ...)` must resolve (comment-lint R4) and exercise the claim on a real implementation.
