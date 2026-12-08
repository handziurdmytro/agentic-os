---
id: adr-0018-jev-first-for-typed-judgments
type: adr
title: Jev first for typed judgments
summary: Typed yes/no, choice and score judgments go to Jev when JEV_API_KEY is set, else to a cheap model; high-risk nodes stay on a model judge. Amends ADR-0010 (Jev no longer eval-gated).
tags: [decision, jev, aos-jev, aos-model, aos-verify, aos-kernel, aos-harness, aos-cli]
related: [adr-0010-typed-decision-seam, adr-0011-per-run-spend-ledger, adr-0006-structured-output-over-forced-tools, aos-jev, aos-model, aos-verify, aos-kernel, aos-harness, aos-cli]
sources: [crates/aos-jev/src/lib.rs::JevDecider, crates/aos-jev/src/wire.rs::encode, crates/aos-model/src/decide.rs::ModelDecider, crates/aos-verify/src/lib.rs::CommandVerifier, crates/aos-cli/src/solve.rs::JudgeChoice, crates/aos-kernel/src/lib.rs, crates/aos-harness/src/agent.rs, kb/decisions/ADR-0010-typed-decision-seam.md]
status: draft
confidence: inferred
last_verified: 2026-12-08@a4a887b
decision: proposed
---
# ADR-0018: Jev first for typed judgments

Date: 2026-12-08 · Decision: proposed · Deciders: owner

## Context
ADR-0010 put Jev behind evals and a spike. The owner asked on 2026-12-07 to use Jev wherever a
judgment is a typed question. The wire format is known from the owner's mneme client
(mneme/ai/jev/jev.go), which runs against the live API. No AOS eval of Jev against a model judge
exists yet.

## Decision
- `aos solve --judge jev|model|none`; default `jev` when `JEV_API_KEY` is set, else `model`
  (Claude Haiku, low effort). The same optional `judge` field is accepted by `POST /api/solve`.
- High-risk nodes always use a model judge (Claude Sonnet, medium effort). This is cheaper than
  the Opus/high named in ADR-0010 and docs/ARCHITECTURE.md; the owner's brief asked for it.
- The judge runs only after every verify command passed: one YesNo question per acceptance item,
  asked concurrently; the node passes only if every P(yes) is at least 0.5. A judge error fails
  the attempt (`judge unavailable`), never passes it.
- Each decision is logged as `EventKind::Decided` in the request session and its cost counts
  toward the attempt and the request total.
- Limits kept from ADR-0010: deterministic checks first, Jev never approves tools, never writes text.

## Uses
All share the one low-risk judge decider of `aos solve`; `--judge none` disables every use. Each is
logged as `Decided` and its cost counts toward the request total.
- Verify judge, one YesNo per acceptance item (aos-verify); fails closed.
- `complexity` Score before routing a node; may only raise the planner's value (aos-kernel); fails to the planner value.
- `next_step` Choice after a failed attempt: replan now or escalate (aos-kernel); fails to escalation.
- Tool guard: `call_off_task` YesNo before a non-read-only, non-sandboxed call, can only block, fails open;
  `injection` YesNo on read_file/bash output, marks the output as data (aos-harness).
- Not yet: intake intent and ambiguity.

## Consequences
- A command-verified node can now fail on the judge; evals must count judge false rejects.
- Jev choice questions are asked twice (forward and reversed option order) and averaged, because
  Jev favours the first option (mneme gotcha jev-first-option-bias).

## Alternatives considered
- Keep Jev eval-gated: the owner chose to adopt it first and measure afterwards.
- Opus judge for high risk: about 5x the Sonnet cost per question with no measurement either way.

## Revisit when
The eval in evals/README.md shows Jev's verdicts disagree with the hidden checks more often than
the model judge, or the judge adds more than 10% to cost per verified task.
