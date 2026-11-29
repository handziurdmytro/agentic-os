---
id: aos-harness
type: module
title: aos-harness
summary: Stateless agent loop for one attempt: model call → tool dispatch → events, resumable from the log. Seam: Harness.
tags: [module, harness]
related: [adr-0002-event-log-source-of-truth, aos-llm, aos-tools]
sources: [crates/aos-harness/src/lib.rs, crates/aos-harness/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
---
# aos-harness

Seam: `Harness` (run) — `crates/aos-harness/src/lib.rs`.

## Depends on
- aos-core — ids, ModelChoice, Spend
- aos-llm — ModelProvider
- aos-tools — Tool
- aos-store — EventLog
- aos-context — ContextPack

## Invariants
- One attempt = one conversation on one ModelChoice; tools and effort fixed (I8) (check: M2 tests)
- Prompt layout system → tools → context pack → conversation; breakpoints after tools and at the latest message (check: M2 tests on request bodies)
- No state outside the event log (check: M2 resume test)

## Status
M0: trait + AttemptSpec/AttemptOutcome. M2: the minimal Claude Code loop.

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]` with an M0 `Unimplemented` variant; replace it as real errors appear.
