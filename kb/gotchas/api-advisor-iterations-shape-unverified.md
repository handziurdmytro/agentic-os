---
id: api-advisor-iterations-shape-unverified
type: gotcha
title: The usage.iterations shape for advisor calls is unverified
summary: response_advisor.json is hand-written; cost.rs accepts flat and nested iteration counts, so a real shape that differs could price the advisor at zero or leave the reservation charged.
tags: [gotcha, api, advisor, cost]
related: [aos-llm-cost, aos-llm-provider, api-advisor-pairing]
sources: [https://platform.claude.com/docs/en/agents-and-tools/tool-use/advisor-tool, crates/aos-llm/tests/fixtures/messages/response_advisor.json, crates/aos-llm/src/cost.rs::total_cost, crates/aos-llm/src/cost.rs::tests::nested_iteration_usage_shape_is_priced_the_same]
status: active
confidence: inferred
last_verified: 2026-12-09@8a5e8f0
---
**Symptom:** none yet. The fixture is not a recorded response; its `iterations` entries (`message` and `advisor_message` with `model` and flat token counts) follow the documented shape as understood on 2026-12-09.

**Cause:** the field was added to `Usage` as raw JSON. Top-level `input_tokens` and `output_tokens` are assumed to be executor-only (in the fixture they equal the sum of the `message` iterations).

**Fix:** `cost.rs` accepts flat counts and counts nested under `usage`, and any non-`message` iteration with a `model`. An advisor iteration without a priceable model makes the cost unknown and the reservation stays charged in full. A request with an advisor and no `iterations` is never settled.

**Docs check (2026-12-09):** the advisor tool page's usage example has `iterations` under `usage` with flat counts, types `message` and `advisor_message` (the latter with `model`), and top-level `input_tokens`/`output_tokens` equal to the sum of the `message` iterations only, so top-level usage is executor-only and `total_cost` does not double count. Read through a fetch summary, not verbatim; a live recording is still the proof.

**Detect earlier:** record a live advisor response with the fixture recorder (gated, owner-run) and replace the fixture; if top-level usage already includes advisor tokens, `total_cost` double counts and must be changed. Tests: `cost::tests::advisor_iterations_are_priced_at_the_advisor_rates`, `nested_iteration_usage_shape_is_priced_the_same`.
