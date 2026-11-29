---
id: aos-llm-transport
type: module
title: aos-llm HTTP transport
summary: HttpClient and ApiKey in aos-llm: the only holder of ANTHROPIC_API_KEY, headers per request, retry loop on RetryPolicy, streams retried only before the status arrives. Tests offline via wiremock.
tags: [module, llm, transport, security, retry]
related: [aos-llm, adr-0003-own-anthropic-client, invariants, serde-error-text-quotes-values, api-sampling-and-prefill-removed, wiremock-dropped-server-keeps-port]
sources: [crates/aos-llm/src/transport.rs::ApiKey, crates/aos-llm/src/transport.rs::ApiKey::from_lookup, crates/aos-llm/src/transport.rs::ClientConfig, crates/aos-llm/src/transport.rs::HttpClient, crates/aos-llm/src/transport.rs::HttpClient::send, crates/aos-llm/src/transport.rs::beta_header, crates/aos-llm/src/transport.rs::tests::api_key_debug_is_redacted, crates/aos-llm/src/transport.rs::tests::api_key_only_from_anthropic_api_key, crates/aos-llm/src/transport.rs::tests::client_debug_has_no_key, crates/aos-llm/src/transport.rs::tests::client_config_serde_round_trip, crates/aos-llm/tests/transport.rs::error_display_never_contains_key, crates/aos-llm/tests/transport.rs::retries_429_then_succeeds, crates/aos-llm/tests/transport.rs::does_not_retry_400, crates/aos-llm/src/retry.rs::RetryPolicy::next_delay, tasks/T-0011.json, tasks/reports/T-0011.md]
status: active
confidence: verified
last_verified: 2026-11-30@35f8c15
---
# aos-llm HTTP transport

Verified against the T-0011 working tree (opus/high, attempt 2, reviewer PASS); the code was not
yet committed when this card was written. Re-check `last_verified` after the commit.

## Key handling (I1)
- `ApiKey` has no Serialize, Deserialize or Clone; `Debug` prints `ApiKey(<redacted>)`. The only
  constructors are `from_env()` and `from_lookup(f)`, and both look up exactly `API_KEY_ENV`
  (`ANTHROPIC_API_KEY`). Empty or whitespace-only and missing values give `Error::MissingApiKey`.
  Tests: `transport::tests::api_key_only_from_anthropic_api_key`, `empty_or_missing_key_is_error`.
- `from_lookup` exists because edition 2024 makes `std::env::set_var` unsafe and it is forbidden here.
  Tests inject a lookup closure instead of mutating the environment. `grep set_var crates/aos-llm/` must be empty.
- The key is attached per request as a sensitive `x-api-key` header, never as a reqwest default
  header. Requests go only to `ClientConfig.base_url`.
- `HttpClient` Debug and `ClientConfig` Debug contain no key. Tests: `client_debug_has_no_key`,
  `error_display_never_contains_key` (Display and Debug of `Error` from 401, 400 and transport failure).

## Request and retry contract
- Every request sends `anthropic-version: ANTHROPIC_VERSION` (`2026-10-21`). POST also sends
  `content-type: application/json`. `anthropic-beta` is sent only when betas are non-empty: sorted,
  deduplicated, empty strings dropped, comma-joined (`beta_header`). Test: `beta_header_sorted_deduplicated`.
- Non-2xx responses go through `api_error::api_error(status, body, ResponseMeta)`. Transport errors
  use `reqwest::Error::without_url()`, so URLs and therefore the path never reach error text.
- `send` loops: a retryable error gets `RetryPolicy::next_delay(attempt, err, rng)` and a
  `tokio::time::sleep`; `None` returns the error. One `fastrand::Rng` per client, behind a `Mutex`
  (a poisoned lock is recovered with `into_inner`). Tests: `retries_429_then_succeeds`,
  `retries_529_overloaded`, `does_not_retry_400`, `auth_401_typed_not_retried`,
  `exhausted_retries_return_last_error`, `should_retry_false_stops`.
- Streams (`post_stream`, `get_stream`) retry only until the status is 2xx. A body error after that
  is `Error::Transport` inside the stream and is not retried. Stream methods return
  `impl Stream + use<..>`, so the stream borrows neither the client nor the body.
- A body that fails to serialize gives `InvalidRequest` with a fixed message, no serde text (see
  `serde-error-text-quotes-values`).

## Logging
- Tracing events carry method, path, status, attempt and request-id only. Headers and bodies are
  never logged (invariant I1).

## Open items (reviewer notes, T-0011, not blocking)
- `decode_response` and the two stream body mappers wrap `reqwest::Error` without `.without_url()`.
  No key leaks (the URL never holds the key), but the three sites are inconsistent. Fix in a follow-up card.
- Untested: a retry on a status error before the body (streams), and `get_stream` with betas.
- A body-read failure on a non-2xx response is retryable (`Error::Transport`, via `next_delay`).
  Not covered by a test; wiremock cannot easily provoke it.
- Tests use `RetryPolicy { base_delay: 1 ms }` and `retry-after: 0`, so the suite does not sleep.
