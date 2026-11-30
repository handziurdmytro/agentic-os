---
id: api-advisor-pairing
type: gotcha
title: Advisor tool rejects some executor/advisor pairs
summary: The advisor must be at least as capable as the executor; a Sonnet 5.5 executor rejects Opus 4.8/4.7 and Sonnet 5 advisors and gets encrypted advice; Fable 5.2 executors take only Fable/Mythos 5.2.
tags: [gotcha, api, advisor, routing]
related: [adr-0004-routing-ladder, aos-llm, aos-router]
sources: [anthropic-api-reference-2026-11-03, claude-code-bundle-tool-use-concepts, crates/aos-llm/src/advisor.rs::PAIRINGS, crates/aos-llm/src/advisor.rs::validate_pair, crates/aos-llm/src/advisor.rs::advice_is_encrypted, crates/aos-llm/src/convert.rs::tests, tasks/T-0007.json, tasks/T-0023.json]
status: active
confidence: inferred
last_verified: 2026-11-30@4d38ff4
---
**Symptom:** 400 when enabling `advisor_20260301` with beta `advisor-tool-2026-03-01`.

**Cause:** pairing rules (reference cached 2026-11-03): the advisor must be at least as capable as the
executor. The full allow table is `advisor.rs::PAIRINGS`, the source of truth for the code. Summary:
claude-sonnet-5-5 accepts 9 advisors (Opus 5.5/5, Fable/Mythos 5.x, Sonnet 5.5) but not Opus 4.8/4.7,
Sonnet 5 or Haiku; claude-fable-5-2 and claude-mythos-5-2 accept only the 5.2 pair; an executor
missing from the table has no advisor. Every advisor a Sonnet 5.5 executor gets returns
encrypted `advisor_redacted_result` (`advice_is_encrypted`), which must be replayed verbatim.
`max_uses` caps calls per turn only.

**Fix:** `AdvisorTool::new` calls `validate_pair` before any request is built, so a bad pair fails
locally with `Error::InvalidRequest`. The ladder rung sonnet/medium + opus-5-5 is valid. Never parse
encrypted advice.

**Detect earlier:** `advisor::tests::ladder_advisor_rung_is_valid` checks the one rung with an advisor
by literal value, not from `aos-router::LADDER` (aos-llm has no edge to aos-router). A Haiku advisor on a
Sonnet 5.5 executor is checked at the `to_wire` level by `convert::tests::advisor_maps_to_advisor_tool_and_beta` (T-0023). A test over every
LADDER rung with an advisor needs a card that adds the dev-dependency edge.
