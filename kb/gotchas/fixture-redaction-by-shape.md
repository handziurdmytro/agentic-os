---
id: fixture-redaction-by-shape
type: gotcha
title: Recorder redacts the API key by shape, not by value
summary: Resolved by T-0028: the recorder replaces the exact key value before shape redaction. Kept for history; do not reintroduce a shape-only redact as the sole key defence.
tags: [gotcha, fixtures, secrets, aos-llm]
related: [gated-live-recording, aos-llm-transport, invariants]
sources: [crates/aos-llm/examples/record_fixtures.rs::redact, crates/aos-llm/examples/record_fixtures.rs::write_text, crates/aos-llm/src/transport.rs::HttpClient::redact_key, crates/aos-llm/src/transport.rs::ApiKey, tasks/T-0015.json, tasks/reports/T-0015.md, tasks/T-0028.json, tasks/reports/T-0028.md]
status: deprecated
confidence: verified
last_verified: 2026-11-30@944674b
---
**Symptom (before T-0028):** a key without the `sk-ant-` prefix in a recorded body would have reached
`target/fixture-recordings/` unredacted.

**Cause:** `redact(&str)` matches only the `sk-ant-` prefix and token characters. `ApiKey` has no
accessor (invariant I1), so the recorder could not know the key value.

**Resolution (T-0028, verified):** Option A. `HttpClient::redact_key` replaces every occurrence of the
exact key value with `<api-key>`; `MessagesClient::redact_key` delegates to it. The recorder's
`write_text` applies `client.redact_key` first and the shape-based `redact` second. Tests:
`transport::tests::redact_key_replaces_exact_value`,
`record_fixtures::tests::redact_removes_unprefixed_key`. A partial prefix is not redacted (by design).

**Known limit:** `redact_key` returns the text unchanged if the key is not visible ASCII (inferred:
`HeaderValue::from_str` in `HttpClient::new` already rejects such keys, so this branch is unreachable
today).

**Detect earlier:** any new write path in the recorder must go through `write_text`; a raw
`std::fs::write` in the example is the regression to look for.
