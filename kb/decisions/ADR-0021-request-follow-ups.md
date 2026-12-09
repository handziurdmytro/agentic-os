---
id: adr-0021-request-follow-ups
type: adr
title: Follow-up messages continue a solve request in its own request session
summary: A follow-up to an ended solve request is a new round in the same request session; earlier spend is charged first, unpassed earlier nodes become replaced.
tags: [decision, kernel, solve, budget, follow-up]
related: [adr-0002-event-log-source-of-truth, adr-0015-spend-carried-across-resume, aos-kernel, aos-core, aos-planner, aos-cli, aos-ui]
sources: [crates/aos-kernel/src/lib.rs::LocalKernel, crates/aos-kernel/src/lib.rs::outcome_from_events, crates/aos-core/src/event.rs::EventKind, crates/aos-cli/src/ui.rs, crates/aos-kernel/tests/solve.rs]
status: active
confidence: verified
last_verified: 2026-12-09@030c17d
decision: proposed
---
# ADR-0021: Request follow-ups in the same request session

Date: 2026-12-09 · Decision: proposed, awaiting the owner · Deciders: owner (asked for follow-ups), implementing agent

## Context
A solve request session (`request_received`, `planned`, `node_routed`, `attempt_recorded`, ...,
`run_ended`) could not be continued: a second request about the same work started from zero, with a
fresh $5 cap and no record of what already passed.

## Decision
1. `LocalKernel::follow_up` appends to the existing request session; `seq` continues. It needs the
   first event `request_received` (else `RequestNotFound`) and the last `run_ended` (else
   `RequestNotEnded`: running, or interrupted). (test: crates/aos-kernel/tests/solve.rs::follow_up_refuses_unknown_and_unfinished_requests)
2. Log `follow_up_received {text}`, then charge the earlier rounds' cost (`outcome_from_events`
   cost) to the new ledger before any model call, as ADR-0015 does for resume; a refused charge ends
   the round `budget_exceeded`. (test: crates/aos-kernel/tests/solve.rs::follow_up_whose_earlier_cost_exceeds_the_cap_ends_on_the_budget)
3. The planner text is labelled: original request, earlier follow-ups, earlier nodes (id, title,
   passed or not), the follow-up. New ids must differ from every earlier id; deps may name only
   earlier nodes that passed. A violation is an invalid plan, as today. (test: crates/aos-kernel/tests/solve.rs::follow_up_plan_reusing_an_earlier_id_is_an_invalid_plan)
4. Earlier nodes that did not pass are marked `replaced`; the round runs with the usual routing,
   escalation and one re-plan, and ends with its own `run_ended`. Attempt sessions stay
   `<request>-<node>-<n>`, unique because node ids are. (test: crates/aos-kernel/tests/solve.rs::follow_up_after_a_failed_request_replaces_the_failed_nodes)
5. `verified` = status verified and every non-replaced node passed, which after the marking is the
   earlier passed nodes plus this round's nodes. `outcome_from_events` replays rounds the same way. (test: crates/aos-kernel/tests/solve.rs::follow_up_after_a_verified_request_runs_a_new_round_in_the_same_session)
6. The workdir is `request_received.workdir` (new field, `#[serde(default)]`); older logs fall back
   to the first attempt session's `session_started.workdir`.

## Consequences
- One request id holds the whole conversation; `/api/requests/{id}` and its SSE stream show every round.
- The cap is per request across rounds, not per invocation (ADR-0015 extended to solve).
- Earlier passed nodes count toward `verified` but are not re-verified; later work that breaks them
  is caught only by the new nodes' own verify commands.

## Alternatives considered
- A new request session linked to the parent: needs a link kind and a merged outcome; rejected as more surface.
- Reset spend per follow-up: lets a chain of follow-ups exceed the cap; rejected (same reason as ADR-0015).
- Re-verify all earlier passed nodes each round: safer, costs verify time and judge calls; open for the owner.

## Revisit when
- The owner decides on re-verifying earlier nodes, or parallel execution changes the round model.
