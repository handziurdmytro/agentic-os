---
id: api-known-block-malformed-fails-message
type: gotcha
title: Known content block type with changed fields fails the whole message
summary: Resolved by T-0017: a malformed text, image, tool_use or tool_result block now falls back to Unknown(RawBlock) with a warn. Kept for history; do not reintroduce a hard error.
tags: [gotcha, serde, api, aos-llm, compatibility]
related: [forward-compatible-serde, aos-llm, serde-error-text-quotes-values, api-thinking-blocks-model-bound]
sources: [crates/aos-llm/src/types/content.rs::ContentBlock, crates/aos-llm/src/types/response.rs::tests::malformed_block_does_not_fail_response, crates/aos-llm/src/types/content.rs::tests::malformed_text_block_falls_back_to_raw, tasks/T-0002.json, tasks/T-0017.json, tasks/reports/T-0017.md]
status: deprecated
confidence: verified
last_verified: 2026-11-30@05b3ea0
---
**Symptom (before 2026-11-29 fix):** a Messages response with a new or changed field on a known block
type (for example `text` sent as an object) failed with a deserialize error for the whole `MessageResponse`.

**Cause:** `ContentBlock` propagated the typed-struct error with `?`; only unknown `type` values had a
raw fallback. Found while reviewing T-0002.

**Resolution (T-0017, verified):** option (a) from the original fix. On a typed-struct error,
`ContentBlock::deserialize` returns `Unknown(RawBlock(original))` and logs a value-free `warn!`.
Tests: `content::tests::malformed_text_block_falls_back_to_raw`,
`content::tests::malformed_tool_use_falls_back_to_raw`, `response::tests::malformed_block_does_not_fail_response`.
The log reason is built as described in gotcha `serde-error-text-quotes-values`.

**Detect earlier:** any new typed block struct needs a malformed-field test like the ones above.
