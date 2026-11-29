---
id: api-sampling-and-prefill-removed
type: gotcha
title: temperature/top_p/top_k and prefill rejected
summary: With API version 2026-10-21 any temperature/top_p/top_k returns 400 on every model; assistant prefill returns 400 on all current models. Never send them.
tags: [gotcha, api, aos-llm]
related: [aos-llm]
sources: [anthropic-api-reference-2026-11-03]
status: active
confidence: inferred
last_verified: 2026-11-29@0000000
---
**Symptom:** 400 on a request carrying `temperature`, `top_p`, `top_k`, or ending with an assistant turn.

**Cause:** sampling parameters are removed in API version `2026-10-21`; Sonnet 5.5 and Haiku 5.5
already reject non-default values. Last-assistant-turn prefill is rejected on Opus 5.5, Sonnet 5.5,
Haiku 5.5 and Fable 5.2 (reference cached 2026-11-03).

**Fix:** aos-llm request types have no sampling fields; format control via structured outputs or
system prompt. Pin the `anthropic-version` header in one constant.

**Detect earlier:** request-type unit test: serialized JSON never contains these keys.
