# AOS — agent operating system (Rust)

AOS takes a Claude API key and a request, decomposes it into small verifiable task nodes, and runs
each node on the cheapest model configuration that passes verification. Success metric: cost per
VERIFIED task vs. a Claude Code on Opus baseline (see `evals/README.md`).

Architecture: `docs/ARCHITECTURE.md`. Knowledge base: `kb/INDEX.md` (read it first).
Talk to the owner in Ukrainian. Code, comments, commits, cards and kb/ are in English.

## Commands

| What | Command |
|---|---|
| Full gate (comment lint, fmt, clippy -D warnings, rustdoc -D warnings, tests) | `scripts/check.sh` |
| Comment lint (no //, //!; test refs resolve) | `scripts/comment-lint.sh [paths]` |
| One crate | `cargo check -p aos-core` / `cargo test -p aos-core` |
| Card status / validate | `scripts/task.sh status` / `scripts/task.sh validate` |
| Start / finish a card | `scripts/task.sh start T-0001` / `scripts/task.sh done T-0001` |
| Write-scope overlap between cards | `scripts/task.sh conflicts` |
| KB lint / regenerate INDEX | `scripts/kb-lint.sh` / `scripts/kb-index.sh` |
| Hook self-tests | `scripts/test-hooks.sh` |

## Layout

```
crates/aos-*/        one crate per responsibility; deps point toward aos-core, no cycles
docs/ARCHITECTURE.md the architecture, kept in sync with accepted ADRs
tasks/T-NNNN.json    task cards (schema: tasks/schema.json); reports in tasks/reports/
kb/                  knowledge base (rules: kb/README.md); INDEX.md is generated
evals/               cost-per-verified-task measurements
scripts/             check.sh, task.sh, kb-index.sh, kb-lint.sh, test-hooks.sh
.claude/             agents, skills, hooks, rules (path-scoped details)
.aos/                local run state (gitignored): active-task, baselines, hook counters
```

## Workflow

1. Plan: `/aos-plan <intent>` → aos-planner writes cards → `scripts/task.sh validate`.
2. Run: `/aos-run T-NNNN` → implementer of the card's tier → aos-reviewer → (retry one tier up on
   FAIL, max 2) → aos-librarian → one commit `T-NNNN: <title>`.
3. While a card is active (`.aos/active-task`), Edit/Write outside `scope.write`, `tasks/**`, `kb/**`
   is blocked by a hook. Bash writes are caught by the implementer Stop hook (git status vs scope).
4. Every card ends with a report `tasks/reports/T-NNNN.md` (template: `tasks/reports/_TEMPLATE.md`).
5. Knowledge goes to kb/ only through aos-librarian or `/kb-write`. Implementers put facts under
   "KB notes" in their report.

## Hard rules

- Secrets: each provider key is read only from its own env var (`ANTHROPIC_API_KEY`, ...), at the
  edge of its adapter crate. Never in code, logs, tests, kb/, commits.
- Tests never call the real API: wiremock + recorded fixtures. Live calls only in `examples/`
  behind an explicit flag.
- Unknown API fields and enum variants must deserialize (`#[serde(other)]` or raw `Value`).
- No `unwrap()`/`expect()` outside tests and binaries; typed errors with `thiserror`.
- Public cross-crate types: `Serialize + Deserialize`.
- No comments in code (owner, 2026-12-07): no `//`, `//!` or `///`. Remove existing ones from every
  file you touch. An important invariant, contract, unit or hazard goes to the crate's
  `kb/modules/<crate>.md` (with its test reference), never into the code. Clap help text uses
  `#[arg(help = "...")]` / `#[command(about = "...")]`, not `///`. Gate: `scripts/comment-lint.sh`.
- Stay inside the active card's write scope. If the scope is wrong, stop and report the gap; never
  route around the hook with Bash.
- Deterministic before probabilistic: if rustfmt, rg, cargo or a script can do it, no model does it.
- Switch models only at task-node boundaries; never change tools or top-level effort inside a node.
- Budget tokens with count_tokens, never character counts.
- An expensive-to-reverse decision not covered by an ADR: write an ADR with `decision: proposed`,
  take the most conservative option, tell the owner.

Path-scoped details: `.claude/rules/rust.md` (**/*.rs), `.claude/rules/kb.md` (kb/**),
`.claude/rules/tasks.md` (tasks/**).
