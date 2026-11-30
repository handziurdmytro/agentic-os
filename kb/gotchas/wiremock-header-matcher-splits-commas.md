---
id: wiremock-header-matcher-splits-commas
type: gotcha
title: wiremock header matcher splits comma-joined values
summary: wiremock header(name, value) splits request values on commas, so a comma-joined anthropic-beta value never equals the expected string and the mock 404s. Match the raw value with a closure.
tags: [gotcha, testing, wiremock, aos-llm, headers]
related: [aos-llm-transport, wiremock-dropped-server-keeps-port]
sources: [crates/aos-llm/src/transport_tests.rs::get_stream_sends_betas, tasks/reports/T-0020.md, wiremock HeaderExactMatcher]
status: active
confidence: verified
last_verified: 2026-11-30@5c007bd
---
**Symptom:** a mock declared with `header("anthropic-beta", "a-1,b-2")` answers 404 although the
request carries that exact header. The client returns `Api 404`.

**Cause:** wiremock 0.6.5 `HeaderExactMatcher` splits each request header value on `,`, trims the
pieces and compares them with the expected values. The expected `"a-1,b-2"` never equals one piece.
The transport sends the right header; the matcher is the problem. Found in T-0020 attempt 1 (the
test failed first, then the matcher source was read).

**Fix:** match the raw header string with a closure matcher that compares the whole value. Canonical
example: `crates/aos-llm/src/transport_tests.rs::get_stream_sends_betas`.

**Detect earlier:** any wiremock 404 on a request with a comma-joined header points here. Any test that
checks a multi-value header should assert the raw wire value, not the split form.
