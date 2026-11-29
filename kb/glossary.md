---
id: glossary
type: glossary
title: Glossary
summary: AOS terms - node, attempt, rung, ladder, escalation, card, scope, verify, judge, context pack, librarian, cost per verified task, T0.
tags: [glossary, terms]
related: [overview, adr-0004-routing-ladder]
sources: [docs/ARCHITECTURE.md, tasks/schema.json]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
---
# Glossary

| Term | Meaning |
|---|---|
| Request | What a user asks AOS to do; has a budget (`aos_core::RequestId`). |
| Task graph | The planner's DAG of nodes for one request (`aos_core::TaskGraph`). |
| Node | One independently verifiable unit of work (`aos_core::TaskNode`); in the dev harness, a card. |
| Card | `tasks/T-NNNN.json`, the dev-harness form of a node (schema: `tasks/schema.json`). |
| Attempt | One conversation on one model configuration for a node; escalation starts a new attempt. |
| Rung | One configuration on the routing ladder (`aos_core::Rung`), e.g. sonnet/medium + opus advisor. |
| Ladder | The ordered rungs, cheapest first (`aos_router::LADDER`, ADR-0004). |
| T0 | The no-LLM rung: rustfmt, rg, cargo, scripts. |
| Tier | Model family: haiku, sonnet, opus, fable (`aos_core::Tier`). |
| Effort | `output_config.effort`: low, medium, high, xhigh, max. |
| Advisor | A stronger model consulted by the executor inside one request (`advisor_20260301`). |
| Escalation | Moving a node one rung up after a failed verification. |
| Re-plan | Returning a node to the planner after two consecutive failures. |
| Scope | Read/write globs of a node; parallel nodes have disjoint write scopes. |
| Verify | Commands that must exit 0 for a node to pass. |
| Judge | An LLM verdict used only after verify commands pass, when acceptance needs judgement. |
| Context pack | The first user message of an attempt, built under a token budget (`aos_context::ContextPack`). |
| Librarian | The role that turns reports into kb/ updates and telemetry rows. |
| Cost per verified task | Total spend (all attempts, verification, planning) ÷ tasks that passed verification. |
| Session | An append-only event log (`aos_core::SessionId`); one per attempt. |
