---
id: adr-0016-comments-for-agents
type: adr
title: Comments are for agents: no plain comments, gated doc comments
summary: Crate comments are for agents only; no //, //! or trailing comments. A /// states an invariant, contract, unit or hazard, ending in (test: ...) or (unchecked) = no test cited, not proof of absence.
tags: [decision, comments, docs, lint, rules]
related: [invariants, trait-seam, adr-0005-markdown-kb-tantivy, comment-lint-blind-spots, comment-cleanup-over-deletes-contracts]
sources: [tasks/T-0054.json, tasks/reports/T-0054.md, tasks/T-0053.json, tasks/T-0055.json, tasks/T-0056.json, tasks/T-0065.json, .claude/rules/rust.md, CLAUDE.md, .claude/agents/aos-reviewer.md, scripts/comment-lint.sh, scripts/test-comment-lint.sh, scripts/check.sh]
status: draft
confidence: verified
last_verified: 2026-12-04@4ab355f
decision: proposed
---
# ADR-0016: Comments are for agents: no plain comments, gated doc comments

Date: 2026-12-01 · Decision: proposed (owner policy 2026-12-01; the rules are already in force, the ADR is not yet accepted) · Deciders: owner (policy), aos-librarian (drafting from cards T-0053, T-0054)

## Context
Until 2026-12-01 invariant I5 required an invariant doc comment on every public cross-crate type.
Doc comments then restated names and types, and implementers wrote `//` and `//!` notes that rotted.
The owner set a new policy: comments are read by agents only, and the orientation they need lives in
kb/. T-0054 wrote the policy into CLAUDE.md, `.claude/rules/rust.md` and the implementer and reviewer
agents. T-0053 added `scripts/comment-lint.sh`, which checks the mechanical part of the policy.

## Decision
1. No plain `//` comments anywhere in `crates/`, tests included. No `//!` module or crate docs.
   Orientation goes to `kb/modules/<crate>.md`. Content worth keeping goes to a `///` on the item or,
   through the report's KB notes, to kb/ (source: `.claude/rules/rust.md`).
2. A `///` exists only when it carries what the name, signature, types and tests do not: an invariant,
   a contract (pre/postcondition, ordering, idempotence), a unit, or a hazard. One or two terse lines.
   A doc that contradicts the code is fixed to match the code.
3. Each invariant ends with its enforcement: `(test: <path>::<name>)` or `(unchecked)`. The path is
   relative to the crate root, or to the repo root when it starts with `crates/`. `(unchecked)` means
   "no test cited", not "no test exists anywhere". The writer cites a test they know exercises the
   claim, and otherwise writes `(unchecked)`. Nobody searches the whole workspace to prove a test is
   absent. The reviewer fails only on a wrong citation (unresolved, or not exercising the claim on a
   real implementation), never because a test for an `(unchecked)` claim exists somewhere.
   Rationale (owner decision, 2026-12-01): under the old meaning T-0055 needed 2 attempts and T-0056
   failed all 3, because each review found another test in another crate. Proving absence is an
   open-ended search, and the cost per verified card grew. The new rule is deterministic:
   `scripts/comment-lint.sh` R4 still verifies that every cited test resolves.
4. `compile_fail` doctests that pin privacy are tests and stay. `missing_docs` stays off.
5. `scripts/comment-lint.sh [paths]` fails on `//`, `//!`, `////`, trailing and block comments, and on
   a `(test: ...)` reference that does not resolve. The aos-reviewer judges content (item 5).

## Consequences
- Public types keep `#[derive(Serialize, Deserialize)]` (I5) but need no doc comment; agents read the
  signature and the module card. Error enums stay exempt.
- A comment-only card must not change behaviour: `scripts/comment-lint.sh --same-code` compares code
  with HEAD and ignores comment lines and whitespace.
- A `(test: ...)` reference is a claim that the test exercises the invariant. The lint checks only that
  it resolves; the reviewer checks that it fits. The lint misses trailing and mid-line comments and
  string-literal cases: see gotcha `comment-lint-blind-spots`.
- Gate (T-0065, 2026-12-04, verified in scripts/check.sh): the full gate runs `scripts/comment-lint.sh
  crates` first, before the fmt step. The `--all` block runs `scripts/test-comment-lint.sh`. Until
  T-0065 the aos-reviewer item 5 was the only gate.

## Alternatives considered
- Keep an invariant doc on every public cross-crate type (old I5): restatements and drift. Rejected.
- Allow `//` notes for implementers: they become unchecked orientation that rots. Rejected; kb/ holds it.
- Enable `missing_docs`: forces restatements on fields and variants. Rejected.

## Revisit when
- A merged card contains a plain, trailing or mid-line comment that comment-lint missed (one case is
  enough to add a self-test and widen the lint).
- Two consecutive reviews find a `(test: ...)` that names a test which does not exercise the claim.
- An agent reports missing orientation in kb/modules/ that a `//!` used to give.
