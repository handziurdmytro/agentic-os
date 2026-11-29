---
id: api-thinking-blocks-model-bound
type: gotcha
title: Thinking blocks are bound to model and conversation
summary: Thinking blocks must be passed back unchanged; other models drop them, and editing history breaks them. Another reason AOS switches models only at node boundaries.
tags: [gotcha, api, thinking, caching, routing]
related: [adr-0004-routing-ladder, aos-harness]
sources: [anthropic-api-reference-2026-11-03]
status: active
confidence: inferred
last_verified: 2026-11-29@0000000
---
**Symptom:** lost reasoning continuity or 400s after switching model or editing earlier messages.

**Cause:** preserved thinking (reference cached 2026-11-03): a thinking block is valid only for the
model and conversation that produced it; the API silently drops blocks the current model cannot read;
a history-editing check rejects edited prefixes (enforced for accounts created on/after 2026-08-31).

**Fix:** harness keeps conversations append-only and returns `response.content` verbatim; escalation
is a fresh conversation (ADR-0004), never a mid-conversation model swap.

**Detect earlier:** harness test that the request prefix of turn N+1 equals the full request of turn N.
