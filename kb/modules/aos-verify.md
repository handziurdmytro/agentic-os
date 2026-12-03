---
id: aos-verify
type: module
title: aos-verify
summary: Decides pass/fail of an attempt: verify commands first in the sandbox, then an LLM judge only if needed (Opus for high risk). Seam: Verifier.
tags: [module, verify]
related: [adr-0004-routing-ladder, adr-0006-structured-output-over-forced-tools, adr-0009-provider-neutral-model-seam, aos-model]
sources: [crates/aos-verify/src/lib.rs, crates/aos-verify/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-12-04@4ab355f
---
# aos-verify

Seam: `Verifier` (verify) — `crates/aos-verify/src/lib.rs`.

## Depends on
- aos-core — TaskNode
- aos-model — `aos_model::ModelProvider` for the judge model (crates/aos-model/src/provider.rs); no adapter edge
- aos-sandbox — run commands

## Invariants
- A failing command fails the attempt regardless of the judge (I9) (check: M3 tests)
- A failed verdict always has a non-empty reason that the next attempt can use (check: M3 tests)
- The judge never sees the executor transcript (check: review)

## Status
M0: trait + Verdict. M3: implementation. Judge output via structured outputs (ADR-0006).

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]` with an M0 `Unimplemented` variant; replace it as real errors appear.
