---
id: aos-llm-transport
type: module
title: aos-llm HTTP transport
summary: HttpClient and ApiKey: sole holder of ANTHROPIC_API_KEY, URL-free transport errors, retry loop on RetryPolicy; no retry once a stream has its status; error-body reads retry on timeout or connect only.
tags: [module, llm, transport, security, retry]
related: [aos-llm, adr-0003-own-anthropic-client, adr-0008-own-sse-parser, invariants, serde-error-text-quotes-values, api-sampling-and-prefill-removed, wiremock-dropped-server-keeps-port, wiremock-header-matcher-splits-commas, raw-socket-truncation-server]
sources: [crates/aos-llm/src/transport.rs::ApiKey, crates/aos-llm/src/transport.rs::ApiKey::from_lookup, crates/aos-llm/src/transport.rs::ClientConfig, crates/aos-llm/src/transport.rs::HttpClient, crates/aos-llm/src/transport.rs::HttpClient::send, crates/aos-llm/src/transport.rs::transport_err, crates/aos-llm/src/transport.rs::beta_header, crates/aos-llm/src/transport.rs::tests::api_key_debug_is_redacted, crates/aos-llm/src/transport.rs::tests::api_key_only_from_anthropic_api_key, crates/aos-llm/src/transport.rs::tests::client_debug_has_no_key, crates/aos-llm/src/transport.rs::tests::client_config_serde_round_trip, crates/aos-llm/src/transport.rs::HttpClient::redact_key, crates/aos-llm/src/transport.rs::tests::redact_key_replaces_exact_value, tasks/T-0028.json, tasks/reports/T-0028.md, crates/aos-llm/src/error.rs::Error::is_retryable, crates/aos-llm/src/transport_tests.rs::error_display_never_contains_key, crates/aos-llm/src/transport_tests.rs::retries_429_then_succeeds, crates/aos-llm/src/transport_tests.rs::does_not_retry_400, crates/aos-llm/src/transport_tests.rs::body_read_failure_has_no_url, crates/aos-llm/src/transport_tests.rs::stream_retries_status_error_before_body, crates/aos-llm/src/transport_tests.rs::stream_not_retried_after_body_started, crates/aos-llm/src/transport_tests.rs::get_stream_sends_betas, crates/aos-llm/src/transport_tests.rs::error_body_read_failure_not_retried, crates/aos-llm/src/retry.rs::RetryPolicy::next_delay, tasks/T-0011.json, tasks/reports/T-0011.md, tasks/T-0020.json, tasks/reports/T-0020.md, tasks/T-0030.json, tasks/reports/T-0030.md]
status: active
confidence: verified
last_verified: 2026-12-04@4ab355f
---
# aos-llm HTTP transport

Verified at commit 5c007bd (T-0028) plus the T-0030 working tree: the request methods are
pub(crate) and the transport tests run as `transport::http_tests`. Re-check `last_verified` after the
T-0030 commit.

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
- A failed read of a non-2xx error body becomes `Error::Transport`. It is retried only when
  `Error::is_retryable` holds, that is `is_timeout() || is_connect()` (`crates/aos-llm/src/error.rs::Error::is_retryable`).
  Other read failures, such as a truncated body, are not retried. Test: `error_body_read_failure_not_retried`
  (503 with a truncated body, `max_retries` 2, one connection; pins the truncated case only).
  The timeout and connect branch has no test (unchecked). reqwest reports a body-read timeout as a body
  error whose source is a timeout, which `is_timeout()` finds (inferred from reading reqwest 0.13 source).
- `get_stream` sends betas with the same normalization. Test: `get_stream_sends_betas`, which
  checks the raw wire value `a-1,b-2` (see gotcha `wiremock-header-matcher-splits-commas`).
- A body that fails to serialize gives `InvalidRequest` with a fixed message, no serde text (see
  `serde-error-text-quotes-values`).

## Visibility (T-0030)
- `HttpClient` and `ApiKey` are pub and constructible, but `post_json`, `get_json`, `post_stream` and
  `get_stream` are `pub(crate)`: outside the crate nothing can send through a bare `HttpClient`. Sends go
  through `MessagesClient` or `BatchClient`, which validate and reserve spend (ADR-0011).
  (Formerly pinned by a `compile_fail,E0624` doctest on `HttpClient`, removed when code comments were stripped.)
- The transport tests are the in-crate module `transport::http_tests` (`src/transport_tests.rs`, 14 tests),
  so they can call the private methods. `tests/transport.rs` no longer exists.

## Logging
- Tracing events carry method, path, status, attempt and request-id only. Headers and bodies are
  never logged (invariant I1).

## Test conventions
- Tests use `RetryPolicy { base_delay: 1 ms }` and `retry-after: 0`, so the suite does not sleep on retries.
- Body-truncation and connection-count tests use the raw listener in `src/transport_tests.rs` (module `transport::http_tests`); see
  pattern `raw-socket-truncation-server`.

## Open items
- None from the T-0011 review. T-0020 closed the three `without_url` sites, the untested status
  retry before the body, and the untested `get_stream` betas. The T-0011 note said a body-read
  failure on a non-2xx response is retryable; that was wrong for truncated bodies. The T-0063
  review (2026-12-04) corrected the rule: only a timeout or connect failure during that read is retried.
