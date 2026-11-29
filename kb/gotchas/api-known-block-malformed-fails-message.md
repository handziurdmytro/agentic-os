---
id: api-known-block-malformed-fails-message
type: gotcha
title: Known content block type with changed fields fails the whole message
summary: A text, image, tool_use or tool_result block whose fields no longer match our typed structs fails the whole response. Fix: keep the block raw or add a fallback; test with a fixture.
tags: [gotcha, serde, api, aos-llm, compatibility]
related: [forward-compatible-serde, aos-llm, api-thinking-blocks-model-bound]
sources: [crates/aos-llm/src/types/content.rs::ContentBlock, crates/aos-llm/src/types/content.rs::TextBlock, tasks/T-0002.json, tasks/reports/T-0002.md]
status: active
confidence: verified
last_verified: 2026-11-29@ce58cf7
---
**Symptom:** A Messages response that contains a new or changed field on a known block type (for example
`text` sent as an object instead of a string) fails with a deserialize error for the whole `MessageResponse`,
even though the rest of the content is valid.

**Cause:** `crates/aos-llm/src/types/content.rs::ContentBlock` dispatches on `type`. For `text`, `image`,
`tool_use` and `tool_result` it calls `serde_json::from_value` on the typed struct and propagates the error
with `?`. Only unknown `type` values fall back to `Unknown(RawBlock)`. A known type with malformed fields
therefore has no fallback. This conflicts with invariant I3 (a changed API field must not crash AOS). The
gap was found while reviewing T-0002 and is not yet fixed; no test covers it.

**Fix:** Pick one of two options and record it in a card. (a) On a typed-struct error, fall back to
`Unknown(RawBlock)` and log with `tracing`; this keeps thinking-style round-trip intact. (b) Keep the typed
variant but make the struct tolerant of type changes. Option (a) is the conservative default.

**Detect earlier:** Add a fixture under `crates/aos-llm/tests/fixtures/messages/` with a `text` block whose
`text` field is an object, and assert that deserialization of the response either succeeds (option a) or
returns a typed error that names the block. Until that test exists, treat any API change to a known block
type as a crash risk.
