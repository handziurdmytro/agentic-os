---
id: aos-llm
type: module
title: aos-llm
summary: Typed Anthropic Messages client: SSE, tools, cache control, effort, advisor, batch, count_tokens, retries, typed errors, cost accounting. Seam: ModelProvider.
tags: [module, llm]
related: [adr-0003-own-anthropic-client, adr-0006-structured-output-over-forced-tools, api-forced-tool-choice-rejected, api-thinking-config-per-model]
sources: [crates/aos-llm/src/lib.rs, crates/aos-llm/src/error.rs, crates/aos-llm/Cargo.toml, tasks/T-0001.json]
status: active
confidence: verified
last_verified: 2026-11-29@9beb45e
---
# aos-llm

Seam: `ModelProvider` (send, count_tokens) — `crates/aos-llm/src/lib.rs`.

## Depends on
- aos-core — BoxFuture, Tier/Effort, MicroUsd
- reqwest 0.13 (features json, stream, rustls), tokio (time), futures-util, bytes, schemars 1.x, tracing, fastrand
- serde_json — raw Value passthrough for unknown fields

## Error vocabulary (T-0001, verified)
- `crates/aos-llm/src/error.rs::Error` is `#[non_exhaustive]`; `Result<T>` is its alias. Later
  cards must not add variants without a card that owns error.rs.
- `Error::is_retryable` is the only retry rule. Api: `ApiError.should_retry` if set (the
  `x-should-retry` header), else true for kinds RateLimit/Overloaded/Api or status 408/409/429/>=500.
  Transport: timeout or connect. Everything else false. Tests: `error::tests::*` (6 cases).
- `ApiErrorKind::from_type` passes unknown `type` strings through as `Other(raw)`; `as_str` round-trips.
- Display of `ApiError` prints kind, status, message and request_id only (no headers, no key) — inferred
  from `error.rs::ApiError` Display impl; no test yet.
- Error enums do not derive Serialize/Deserialize (they carry sources); see invariant I5.

## Invariants
- API key only from ANTHROPIC_API_KEY, never logged (I1) (check: M1 card)
- Unknown fields/variants deserialize (I3) (check: M1 cards, fixture tests)
- No real API calls in tests (I2) (check: wiremock fixtures, M1)

## Status
M0: trait + placeholder MessageRequest/MessageResponse (raw JSON). T-0001 (done 2026-11-29): deps,
module skeleton (19 empty `//!` files), error vocabulary. Placeholders still in lib.rs until T-0014.

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]` with an M0 `Unimplemented` variant; T-0014 removes it.
- 2026-11-29: reqwest 0.13 TLS feature is named `rustls` (`default-tls` maps to it too); verified via cargo info in T-0001.
