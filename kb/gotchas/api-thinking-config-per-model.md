---
id: api-thinking-config-per-model
type: gotcha
title: Thinking config differs per model
summary: Opus/Sonnet 5.5 reject thinking disabled (Sonnet 5.5 has between_tools); budget_tokens is 400 everywhere current; Haiku 5.5 allows disabled only at effort <= high.
tags: [gotcha, api, thinking, effort, aos-llm]
related: [aos-llm, adr-0003-own-anthropic-client]
sources: [anthropic-api-reference-2026-11-03, docs/ARCHITECTURE.md, crates/aos-llm/src/config.rs::GenerationConfig::new, tasks/T-0004.json]
status: active
confidence: inferred
last_verified: 2026-12-04@4ab355f
---
**Symptom:** 400 on requests that set `thinking` the way older models accepted.

**Cause (reference cached 2026-11-03; confirms and extends the M0 platform facts):**
- claude-opus-5-5: `{type: disabled}` and `budget_tokens` → 400 at every effort. Default effort medium.
- claude-sonnet-5-5: `disabled` → 400; thinking-off is `{type: "between_tools"}` (no other field,
  only at effort ≤ high, no per-message effort change). Default effort high, levels recalibrated.
- claude-haiku-5-5: adaptive by default; `disabled` only at effort ≤ high. Default medium.
- claude-fable-5-2: thinking always on — omit `thinking` or send adaptive. Default high.
- Effort lives in `output_config.effort`, not top level. Display defaults to "omitted".
- Code mapping of `ThinkingMode::Off` (verified in `config.rs::GenerationConfig::new`): Sonnet gives
  `between_tools` and Haiku gives `disabled`, both only at effort <= high; Opus, Fable and Mythos return
  an error; an `Other` model id gives `disabled` at any effort (unchecked, no test).

**Fix:** model the thinking config as a per-model typed enum in aos-llm (implemented T-0004: `GenerationConfig::new`); send effort explicitly.

**Detect earlier:** per-model rule tests in `config::tests` (opus_rejects_thinking_off, sonnet_off_*, haiku_off_*, fable_default_omits_thinking).
