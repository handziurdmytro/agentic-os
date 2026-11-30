---
id: aos-llm-transport
type: module
title: aos-llm HTTP transport
summary: HttpClient and ApiKey in aos-llm: the only holder of ANTHROPIC_API_KEY, URL-free transport errors, retry loop on RetryPolicy; no retry once a stream has its status or a body read fails.
tags: [module, llm, transport, security, retry]
related: [aos-llm, adr-0003-own-anthropic-client, adr-0008-own-sse-parser, invariants, serde-error-text-quotes-values, api-sampling-and-prefill-removed, wiremock-dropped-server-keeps-port, wiremock-header-matcher-splits-commas, raw-socket-truncation-server]
sources: [crates/aos-llm/src/transport.rs::ApiKey, crates/aos-llm/src/transport.rs::ApiKey::from_lookup, crates/aos-llm/src/transport.rs::ClientConfig, crates/aos-llm/src/transport.rs::HttpClient, crates/aos-llm/src/transport.rs::HttpClient::send, crates/aos-llm/src/transport.rs::transport_err, crates/aos-llm/src/transport.rs::beta_header, crates/aos-llm/src/transport.rs::tests::api_key_debug_is_redacted, crates/aos-llm/src/transport.rs::tests::api_key_only_from_anthropic_api_key, crates/aos-llm/src/transport.rs::tests::client_debug_has_no_key, crates/aos-llm/src/transport.rs::tests::client_config_serde_round_trip, crates/aos-llm/src/transport.rs::HttpClient::redact_key, crates/aos-llm/src/transport.rs::tests::redact_key_replaces_exact_value, tasks/T-0028.json, tasks/reports/T-0028.md, crates/aos-llm/src/error.rs::Error::is_retryable, crates/aos-llm/tests/transport.rs::error_display_never_contains_key, crates/aos-llm/tests/transport.rs::retries_429_then_succeeds, crates/aos-llm/tests/transport.rs::does_not_retry_400, crates/aos-llm/tests/transport.rs::body_read_failure_has_no_url, crates/aos-llm/tests/transport.rs::stream_retries_status_error_before_body, crates/aos-llm/tests/transport.rs::stream_not_retried_after_body_started, crates/aos-llm/tests/transport.rs::get_stream_sends_betas, crates/aos-llm/tests/transport.rs::error_body_read_failure_not_retried, crates/aos-llm/src/retry.rs::RetryPolicy::next_delay, tasks/T-0011.json, tasks/reports/T-0011.md, tasks/T-0020.json, tasks/reports/T-0020.md]
status: active
confidence: verified
last_verified: 2026-11-30@944674b
---
# aos-llm HTTP transport

Verified against the T-0020 working tree (haiku/high, attempt 1, reviewer PASS) on top of commit
1469b14. The T-0020 change is not committed when this entry is written. Re-check `last_verified`
after the commit.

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
- Exact-value redaction (T-0028): `HttpClient::redact_key(text)` replaces every whole occurrence of the
  key with `<api-key>` and returns the key to no caller. A partial prefix is left unchanged. It is the
  only public way to act on the key value; the recorder uses it through `MessagesClient::redact_key`.
  Test: `transport::tests::redact_key_replaces_exact_value`. Non-visible-ASCII keys cannot reach it:
  `HttpClient::new` rejects them via `HeaderValue::from_str` (inferred from the http crate contract).

## Request and retry contract
- Every request sends `anthropic-version: ANTHROPIC_VERSION` (`2026-10-21`). POST also sends
  `content-type: application/json`. `anthropic-beta` is sent only when betas are non-empty: sorted,
  deduplicated, empty strings dropped, comma-joined (`beta_header`). Test: `beta_header_sorted_deduplicated`.
- Every reqwest error that leaves `transport.rs` goes through the private `transport_err`, which
  calls `reqwest::Error::without_url()`. URLs and therefore the path never reach error text. The
  client builder, `decode_response`, both stream body mappers and both arms of `send` use it.
  Test: `body_read_failure_has_no_url` (first error of `post_json`, `post_stream` and `get_stream`).
- Non-2xx responses go through `api_error::api_error(status, body, ResponseMeta)`.
- `send` loops: a retryable error gets `RetryPolicy::next_delay(attempt, err, rng)` and a
  `tokio::time::sleep`; `None` returns the error. One `fastrand::Rng` per client, behind a `Mutex`
  (a poisoned lock is recovered with `into_inner`). Tests: `retries_429_then_succeeds`,
  `retries_529_overloaded`, `does_not_retry_400`, `auth_401_typed_not_retried`,
  `exhausted_retries_return_last_error`, `should_retry_false_stops`.
- Status errors before the body are retried: a 529 then a 200 gives the 200 body to `post_stream`
  and two requests. Test: `stream_retries_status_error_before_body`.
- A body-read failure after a 2xx status is `Error::Transport` inside the stream and is NOT retried
  (ADR-0008: never silently re-POST a billed request). The server sees exactly one connection.
  Test: `stream_not_retried_after_body_started`. Stream methods return `impl Stream + use<..>`, so
  the stream borrows neither the client nor the body.
- A body-read failure on a non-2xx response is also NOT retried. The error body is read to build
  the API error; if that read fails the result is `Error::Transport`, and `Error::is_retryable`
  is true for `Transport` only on `is_timeout() || is_connect()` (`crates/aos-llm/src/error.rs::Error::is_retryable`).
  Test: `error_body_read_failure_not_retried` (503 with a truncated body, `max_retries` 2, one connection).
  This pins current behaviour; making it retryable is a decision with its own card.
- `get_stream` sends betas with the same normalization. Test: `get_stream_sends_betas`, which
  checks the raw wire value `a-1,b-2` (see gotcha `wiremock-header-matcher-splits-commas`).
- A body that fails to serialize gives `InvalidRequest` with a fixed message, no serde text (see
  `serde-error-text-quotes-values`).

## Logging
- Tracing events carry method, path, status, attempt and request-id only. Headers and bodies are
  never logged (invariant I1).

## Test conventions
- Tests use `RetryPolicy { base_delay: 1 ms }` and `retry-after: 0`, so the suite does not sleep on retries.
- Body-truncation and connection-count tests use the raw listener in `tests/transport.rs`; see
  pattern `raw-socket-truncation-server`.

## Open items
- None from the T-0011 review. T-0020 closed the three `without_url` sites, the untested status
  retry before the body, and the untested `get_stream` betas. The T-0011 note that a body-read
  failure on a non-2xx response is retryable was wrong; the code and this entry now say not retried.
