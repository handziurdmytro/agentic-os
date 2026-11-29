---
id: adr-0010-typed-decision-seam
type: adr
title: Typed decision seam, with Jev as an experimental backend
summary: Yes/no, choice and score judgments go through a Decider seam returning a typed value and a probability; the default is an LLM with structured output, Jev is gated by evals.
tags: [decision, aos-model, aos-verify, aos-planner, jev]
related: [adr-0009-provider-neutral-model-seam, adr-0006-structured-output-over-forced-tools, adr-0004-routing-ladder, aos-verify, aos-planner]
sources: [docs/ARCHITECTURE.md, evals/README.md]
status: active
confidence: inferred
last_verified: 2026-11-29@0000000
decision: accepted
---
# ADR-0010: Typed decision seam, with Jev as an experimental backend

Date: 2026-11-29 · Decision: accepted by the owner on 2026-11-29 · Deciders: owner, founding engineer

## Context
Several pipeline steps need a judgment, not text: the verifier's LLM judge (pass/fail), the
intake's complexity estimate (1..5), escalate-or-replan after a failed attempt. Jev (TypeSafe AI,
public since 2026-09) is a decision model: it answers typed questions (yes/no, choice, score) with
a probability and no text. Its speed, cost and accuracy figures are vendor claims; its API is in
early access and not yet read by us. Text from agents reaches these judgments, so they are a
prompt-injection surface.

## Decision
- `aos-model` gains a `Decider` seam: `decide(Question) -> BoxFuture<Result<Decision>>`.
  `Question { kind: YesNo | Choice { options } | Score { min, max }, prompt, evidence: Vec<Part> }`;
  `Decision { value, probability }` with the value valid for the kind and probability in [0, 1].
  Every decision is logged as an event with the backend, cost and probability.
- Default backend: `ModelDecider` over any `ModelProvider`, answering via structured output
  (ADR-0006). Jev is a second backend behind a feature flag, written only after a spike card
  reads TypeSafe's documentation; no live call without the owner's approved budget.
- Allowed uses: the verify judge for low and medium risk (high risk stays on Opus/high per
  docs/ARCHITECTURE.md), intake complexity, escalate-or-replan. A probability below the configured
  threshold falls back to the default backend.
- Not allowed: anything a command can decide (deterministic first), the router's ladder policy
  (ADR-0004 stays statistics, no model), approvals of `Risk::Irreversible` tools.
- Evidence from agents is data: the prompt states the question; evidence is never instructions.
- A backend is adopted for a use only when evals show its decisions agree with the hidden checks
  at least as well as the default, at lower cost per verified task.

## Consequences
- Judgments become comparable across backends (same question, same typed answer).
- One more seam and event kind; ModelDecider must map probabilities from a model that only states
  confidence, so its probabilities are coarse.

## Alternatives considered
- Call Jev directly from aos-verify: locks a pre-1.0 vendor API into a core crate.
- No seam, always an LLM judge: forgoes a potentially much cheaper judge without measuring it.

## Revisit when
The Jev spike shows its API cannot express our questions, or evals show no cost or accuracy gain.
