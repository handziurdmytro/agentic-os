---
id: api-forced-tool-choice-rejected
type: gotcha
title: Forced tool_choice returns 400
summary: Opus 5.5, Sonnet 5.5, Fable 5.2 reject tool_choice any/tool (also on count_tokens and Batches). Use auto + strict tools, or output_config.format.
tags: [gotcha, api, tools, aos-llm]
related: [adr-0006-structured-output-over-forced-tools, aos-llm]
sources: [anthropic-api-reference-2026-11-03]
status: active
confidence: inferred
last_verified: 2026-11-29@0000000
---
**Symptom:** `400 invalid_request_error`: tool_choice type "tool"/"any" not supported for this model.

**Cause:** forced tool use was removed on claude-opus-5-5, claude-sonnet-5-5 and claude-fable-5-2
(Anthropic API reference cached 2026-11-03; not yet confirmed by a live call). `{type: "none"}` and
`auto` with `disable_parallel_tool_use` still work.

**Fix:** `tool_choice: auto` + `strict: true` on the tool + an instruction naming the tool; for
JSON-only results use `output_config.format` (ADR-0006, proposed).

**Detect earlier:** aos-llm's typed tool_choice should make forced modes unrepresentable for these
models; a unit test asserts the serialized request never contains them.
