---
id: api-advisor-pairing
type: gotcha
title: Advisor tool rejects some executor/advisor pairs
summary: The advisor must be at least as capable as the executor; a Sonnet 5.5 executor rejects Opus 4.8/4.7 and Sonnet 5 advisors and gets encrypted advice; Fable 5.2 executors take only Fable/Mythos 5.2.
tags: [gotcha, api, advisor, routing]
related: [adr-0004-routing-ladder, aos-llm]
sources: [anthropic-api-reference-2026-11-03]
status: active
confidence: inferred
last_verified: 2026-11-29@0000000
---
**Symptom:** 400 when enabling `advisor_20260301` with beta `advisor-tool-2026-03-01`.

**Cause:** pairing rules (reference cached 2026-11-03): advisor ≥ executor; claude-sonnet-5-5 accepts
only its listed advisors (claude-opus-5-5 is fine; Opus 4.8/4.7/4.6, Sonnet 5, Sonnet 4.6 are not), and
every advisor it accepts returns encrypted `advisor_redacted_result`; a claude-fable-5-2 executor
accepts only claude-fable-5-2 or claude-mythos-5-2. `max_uses` caps calls per turn only.

**Fix:** aos-llm validates the pair before sending; the ladder rung sonnet/medium + opus-5-5 is valid.
Treat encrypted advice as opaque: pass it back, never parse it.

**Detect earlier:** a unit test over all LADDER rungs with an advisor checks the pair table.
