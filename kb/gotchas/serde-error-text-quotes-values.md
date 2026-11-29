---
id: serde-error-text-quotes-values
type: gotcha
title: serde_json error text quotes the offending value
summary: Logging a serde_json error's Display text leaks block content (invalid-type errors quote the value). Log only missing-field names and err.classify(); see content.rs::safe_reason.
tags: [gotcha, serde, logging, privacy, aos-llm]
related: [api-known-block-malformed-fails-message, forward-compatible-serde, aos-llm]
sources: [crates/aos-llm/src/types/content.rs::safe_reason, crates/aos-llm/src/types/content.rs::tests::safe_reason_never_contains_block_content, crates/aos-llm/src/error.rs::Error, crates/aos-llm/src/error.rs::Error::decode, crates/aos-llm/src/error.rs::tests::decode_display_has_no_value, crates/aos-llm/src/tools.rs::parse_tool_input, crates/aos-llm/src/tools.rs::tests::parse_tool_input_error_hides_input_value, tasks/T-0017.json, tasks/reports/T-0017.md, tasks/T-0006.json, tasks/T-0018.json]
status: active
confidence: verified
last_verified: 2026-11-30@45a0af9
---
**Symptom:** a `tracing::warn!` that logs `err.to_string()` for a malformed block prints the block's
own data. Found in T-0017 attempt 1 (haiku/high, failed review): the log contained
`invalid type: string "SECRET", expected ...`.

**Cause:** serde_json's Display for invalid-type errors embeds the offending value. Only
`missing field` messages name a struct field instead of a value. Logging the whole error therefore
logs user or model content (invariant I1 and the no-content-in-logs rule).

**Fix:** `content.rs::safe_reason` keeps `missing field `name`` only when the name is a plain
identifier, and otherwise logs `err.classify()` (the error category). The `warn!` passes only
`block_type` and that reason. Test: `content::tests::safe_reason_never_contains_block_content`
asserts that the sentinel appears in the raw error text and not in `safe_reason`.

**Also `Error::Decode`:** fixed by construction in T-0018. `Error::decode` keeps only `err.classify()`,
line and column, and drops the serde error (verified: `error.rs::tests::decode_display_has_no_value`).

**Detect earlier:** when a log line takes a serde error, add a sentinel-value test that checks the
logged reason, not only the returned error. Review must read every `warn!`/`error!` in `types/`.
