---
id: adr-0020-pooled-routing-buckets
type: adr
title: Pooled routing buckets as a fallback for the statistical router
summary: When no rung has 20 observations for (kind, complexity), the statistical router retries on the bucket pooled over all kinds with the same complexity; only then does it use the policy.
tags: [decision, routing, cost, statistics]
related: [adr-0004-routing-ladder, aos-router, aos-core, aos-kernel, aos-cli]
sources: [crates/aos-router/src/lib.rs::StatsRouter, crates/aos-core/src/routing.rs::aggregate, crates/aos-router/src/lib.rs::tests::pooled_bucket_covers_a_thin_kind]
status: active
confidence: inferred
last_verified: 2026-12-09@51f2596
decision: proposed
---
# ADR-0020: Pooled routing buckets

Date: 2026-12-09 · Decision: proposed, awaiting the owner · Deciders: owner, M4 part B · Amends: ADR-0004

## Context
ADR-0004 switches to statistics at 20 observations per (kind, complexity, rung). Kinds are free-form planner strings, so most buckets stay thin for a long time and the statistics would rarely apply.

## Decision
1. The router tries the (kind, complexity) bucket first. If at least one usable rung has 20 or more observations there, it decides from that bucket (source `stats`).
2. Otherwise it repeats the computation on the pooled bucket: any kind, same complexity, observations summed per rung (source `pooled`).
3. Only when the pooled bucket has no rung with 20 observations either does it use the policy (source `policy`).
4. Everything else of ADR-0004 is unchanged: Beta posterior mean, the E[C_k] recursion, 5% exploration one rung lower, the policy's floor for irreversible or high-risk nodes.

## Consequences
- Statistics take effect after the first 20 observations of one complexity, not of one kind.
- A kind that differs from the pool (harder or easier than average) is routed by the pool until its own bucket fills.
- Complexity is never pooled across levels.

## Alternatives considered
- Hierarchical Bayes shrinkage of a kind bucket towards the pool: better statistics, more machinery than the data justifies yet.
- Pooling across complexity: mixes tasks the planner called different.

## Revisit when
- The eval shows pooled routing choosing rungs that fail on a specific kind.
- Kinds become a closed set, where per-kind buckets fill fast.
