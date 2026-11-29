---
id: adr-0004-routing-ladder
type: adr
title: Routing ladder with verification-gated escalation
summary: Nodes start on a rung chosen from planner complexity and move up one rung only after a failed verification, each attempt a fresh conversation; statistics take over at 20 observations.
tags: [decision, routing, cost, escalation]
related: [aos-router, aos-verify, adr-0002-event-log-source-of-truth, invariants]
sources: [crates/aos-router/src/lib.rs::LADDER, crates/aos-core/src/model.rs, docs/ARCHITECTURE.md]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
decision: accepted
---
# ADR-0004: Routing ladder with verification-gated escalation

Date: 2026-11-29 · Decision: accepted · Deciders: owner, founding engineer

## Context
Cheap models pass many well-specified small tasks; output tokens on Fable cost 80× Haiku's
(docs/ARCHITECTURE.md price table). The metric is cost per *verified* task, so a cheap failure plus
a retry must be priced in.

## Decision
- Ladder (`crates/aos-router/src/lib.rs::LADDER`): T0 no LLM → haiku/low → haiku/high → sonnet/low →
  sonnet/medium → sonnet/medium + opus-5-5 advisor → opus/medium → opus/high → fable-5-2/high.
- Start rung from complexity 1–5 (table in docs/ARCHITECTURE.md); +1 for irreversible operations or
  `unsafe`; −1 when a KB pattern covers the node kind.
- Escalate one rung only after a failed verification (commands first, then judge). Each attempt is
  a fresh conversation on one model carrying the failure reason; two consecutive failures → re-plan.
- With ≥20 observations in a bucket (kind, complexity, rung), pick the rung minimising
  E[C_k] = c_k + (1 − p_k)(c_verify + E[C_k+1]), p_k from a Beta posterior; route 5% one rung lower.
- Haiku prompts ≤90k tokens (price ×5 above 100k).

## Consequences
- Verification quality bounds routing quality: weak acceptance criteria make cheap rungs look good.
- Model switches only at node boundaries, so caches are per node-role prefix; thinking blocks never
  need to cross models (see `api-thinking-config-per-model`).
- A telemetry row per attempt is mandatory (`kb/routing/log.jsonl` now, the event log later).

## Alternatives considered
- One model at varying effort — kept as an eval baseline (it may win on cache reuse).
- Switching models mid-conversation — invalidates caches; thinking blocks are model-bound.

## Revisit when
Evals show the ladder's cost per verified task is not below the single-model baselines.
