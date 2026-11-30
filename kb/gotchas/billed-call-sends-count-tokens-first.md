---
id: billed-call-sends-count-tokens-first
type: gotcha
title: Billed Messages call sends count_tokens first, so mocks and request indexes break
summary: Each billed call now POSTs count_tokens before /v1/messages (T-0032); tests that mount only the Messages mock or read received_requests()[0] fail. Mount the shared helper, filter by path.
tags: [gotcha, testing, wiremock, budget, llm]
related: [aos-llm-messages, aos-llm-provider, adr-0011-per-run-spend-ledger, invariants, gated-live-recording]
sources: [crates/aos-llm/tests/messages.rs::mount_count_tokens, crates/aos-llm/tests/messages.rs::requests_to, crates/aos-llm/tests/provider.rs::mount_count_tokens, crates/aos-llm/tests/provider.rs::message_requests, crates/aos-llm/src/messages.rs::MessagesClient::reserve, tasks/T-0032.json, tasks/reports/T-0032.md]
status: active
confidence: verified
last_verified: 2026-11-30@64c9851
---
**Symptom:** a wiremock test of a billed call fails with a 404 or a provider error, or an assertion on
`received_requests()[0]` sees a `/v1/messages/count_tokens` request instead of the Messages POST.

**Cause:** `MessagesClient::reserve` POSTs count_tokens before every billed send (ADR-0011, T-0032). The
count is free and not rate-counted, but it is a real request on the mock server, so a mock for
`/v1/messages` alone leaves it unmatched.

**Fix:** mount the count_tokens fixture with the shared helper (`mount_count_tokens`) and read requests
by path (`requests_to` in `tests/messages.rs`, `message_requests` in `tests/provider.rs`). Do not index
`received_requests()`.

**Detect earlier:** `cargo test -p aos-llm --test messages` and `--test provider`. A new billed-call test
that skips the helper fails at its first send, before any assertion on the body.
