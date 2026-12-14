# AOS architecture

Status: M1 done (2026-11-30). Kept in sync with accepted ADRs in `kb/decisions/`. A change to this file
that changes a decision needs a new ADR.

AOS is "Claude Code, rebuilt as an OS, with cost optimisation at its core". It takes a Claude API key
and a request, breaks the request into the smallest independently verifiable subtasks, and runs each
subtask on the cheapest model configuration that will pass verification. Success metric: **cost per
VERIFIED task**, at a success rate equal to or better than a single-model baseline (Claude Code on
Opus). A cheap attempt that fails and is retried is expensive.

## Principles

1. Plan and verify with strong models; execute well-specified small steps with cheap ones. A planning
   error multiplies across every node; an execution error is caught by verification.
2. Switch models only at task-node boundaries. A node is one conversation on one model. Escalation
   means a new attempt in a fresh context, carrying the failure reason. (ADR-0004)
3. The event log is the source of truth; the context window is a projection of it. Harnesses are
   stateless, sessions are append-only logs, sandboxes are disposable. (ADR-0002)
4. Deterministic before probabilistic: if rustfmt, an LSP rename, rg or cargo can do it, no model does
   it. If a check can be a command, it is not an LLM judgement.
5. Modular monolith first: every seam that may become a network boundary is a trait. (ADR-0001)
6. Every optimisation is justified by measurements in `evals/`.

## Request pipeline

```
intake (Haiku/low: trivial | standard | complex)
  → planner (Opus/high; Sonnet/medium for standard requests) → TaskGraph JSON
  → per ready node:
      router (policy, no model)
      → context assembler (no model; hard token budget)
      → executor (routed model, in a sandbox)
      → verifier (commands first, then a judge model; Opus when risk is high)
      → on fail: escalate one rung; on two consecutive fails: back to the planner (re-decompose)
  → integrator (merges worktrees)
  → librarian (Haiku: KB updates and a routing telemetry row)
```

## Routing ladder (ADR-0004)

```
T0 no LLM → haiku/low → haiku/high → sonnet/low → sonnet/medium →
sonnet/medium + opus-5-5 advisor → opus/medium → opus/high → fable-5-2/high
```

Starting rung from planner-assigned complexity 1–5:

| C | Meaning | Start |
|---|---|---|
| 1 | mechanical, one file, exact spec | haiku/low |
| 2 | known pattern, ≤2 files | haiku/high or sonnet/low |
| 3 | feature inside one crate | sonnet/medium |
| 4 | cross-crate design, concurrency, public API, ambiguous spec | sonnet/medium + advisor, or opus/medium |
| 5 | architecture, security, distributed consistency, nondeterministic bugs | opus/high |

Adjustments: +1 for irreversible operations or `unsafe`; +1 per failed verification; −1 when a KB
pattern covers the node kind. Once a bucket (kind, complexity, rung) has ≥20 observations, pick the
rung minimising `E[C_k] = c_k + (1 − p_k)(c_verify + E[C_{k+1}])`, with `p_k` from a Beta posterior,
and route 5% of nodes one rung lower than chosen as exploration. Keep Haiku prompts ≤90k tokens (the
price jumps ×5 above 100k): trim or escalate. Prior: `kb/routing/log.jsonl`.

## Prompt layout and caching (enforced in code)

`system` (static role prompt) → `tools` (fixed per role) → first user message (task card, KB entries,
file slices) → conversation. A 1h-TTL cache breakpoint after tools for role prefixes shared by many
workers, and a moving breakpoint at the latest message. Never change tools or top-level effort inside
a node conversation. Batch API for anything no human is waiting on (KB reindexing, audits, evals).

## Platform facts (checked 2026-11-29; corrections live in kb/gotchas/)

| Model | Input | Cache read | Output (USD / 1M tokens) | Default effort |
|---|---|---|---|---|
| claude-fable-5-2 | 8 | 0.20 | 40 | high |
| claude-mythos-5-2 (verified orgs only; same model as Fable 5.2) | 8 | 0.20 | 40 | high |
| claude-opus-5-5 | 4 | 0.20 | 20 | medium |
| claude-sonnet-5-5 | 2 | 0.10 | 10 | high |
| claude-haiku-5-5 (≤100k prompt) | 0.10 | 0.01 | 0.50 | medium |
| claude-haiku-5-5 (>100k prompt) | 0.50 | 0.05 | 2.50 | medium |

All: 1M context, ≤128k output, adaptive thinking controlled by `output_config.effort`. Opus 5.5 and
Sonnet 5.5 reject `thinking: {type: "disabled"}` and forced `tool_choice` (`any`/`tool`); roles that
need JSON (planner, intake, judge) use `output_config.format`, never forced tool use (ADR-0006). Batch API:
−50%. Advisor tool: `advisor_20260301`, beta `advisor-tool-2026-03-01`. Newer tokenizer: budget
with `count_tokens`. See kb/gotchas/ for details and corrections.

## Crates (Cargo workspace, edition 2024; dependencies point toward aos-core, no cycles)

| Crate | Responsibility | Key seam |
|---|---|---|
| aos-core | domain types (TaskNode, TaskGraph, Budget, Capability, Event, ids); no I/O, no async runtime | — |
| aos-model | provider-neutral model seam: chat types, per-model capabilities, typed decisions, per-run spend ledger, fakes (ADR-0009, ADR-0010, ADR-0011) | `ModelProvider`, `Decider` |
| aos-llm | Anthropic adapter: Messages client with SSE, tools, caching, effort, advisor, batch, count_tokens, retries, typed errors, cost accounting | implements `ModelProvider` |
| aos-store | append-only event log; SQLite now, Postgres later | `EventLog` |
| aos-bus | message bus; in-process now, NATS JetStream later | `Bus` |
| aos-sandbox | git worktrees, landlock/bubblewrap, resource limits | `Sandbox` |
| aos-tools | tools with risk levels; fs read/edit with staleness check, bash, search, git | `Tool` |
| aos-mcp | own minimal MCP client (stdio, streamable HTTP; ADR-0023): server tools as `mcp__<server>__<tool>` tools, capability-filtered per solve node | implements `Tool` |
| aos-kb | markdown + frontmatter KB; tantivy index | `KnowledgeBase` |
| aos-context | ContextPack under a token budget | `ContextAssembler` |
| aos-router | ladder, cost model, stats | `Router` |
| aos-harness | stateless agent loop: model call → tool dispatch → events | `Harness` |
| aos-verify | command checks + judge via `Decider` | `Verifier` |
| aos-planner | decomposition prompts, TaskGraph validation (acyclic, scopes, budgets) | `Planner` |
| aos-kernel | DAG scheduling, concurrency, budgets, escalation, retries | `Kernel` |
| aos-api | axum HTTP + WebSocket | binary |
| aos-cli | ratatui terminal UI | binary |

Async seams are `Send + Sync` traits returning `aos_core::BoxFuture`, used as `Arc<dyn Trait>` (ADR-0007).

Providers (ADR-0009): consumers depend on `aos-model`, only the composition root names adapters.
Provider features are capability-checked hints, rejected (`Unsupported`), never dropped; thinking
and other unmapped blocks are `Part::Opaque`, returned only to the same `ModelRef`; token counts
are exact or unsupported; `Cost` is `Priced`, `Free` or `Unknown`. A provider is off until the
owner enables it. Adapters: aos-llm (Anthropic) in M1; an OpenAI-compatible adapter (Groq,
Gemini) after M1.

Judgments (ADR-0010): yes/no, choice and score questions go through `Decider` (typed value plus
probability). Default backend: a model with structured output; Jev is experimental, eval-gated,
and never decides router policy or irreversible-tool approvals.

Spend (ADR-0011): one `SpendLedger` per run with a hard cap (`AOS_MAX_SPEND_USD`, default 5.00, no
unlimited value) and a requests-per-minute limit. Every billed call reserves its worst case before
any I/O (over cap: nothing is sent), settles to the real cost only on a clean completion, and keeps
the full reservation on any failure. Adapters cannot be built without a ledger.

Preferred libraries: tokio, axum, reqwest (own SSE parser, ADR-0008), serde, schemars (tool JSON schemas
from Rust types), thiserror, tracing + opentelemetry, sqlx, async-nats, tantivy, tree-sitter, gix,
landlock, wiremock.

## Distributed mode (M7)

What exists (M7, done 2026-12-14):

- Coordinator: `aos solve --distributed --bus nats://HOST:4222` (or `memory` for one process). The
  kernel gets a `BusRunner`; every attempt is an `AttemptJob` published on `aos.attempts` (id
  `request:node:attempt`, so a re-publish is deduplicated) and the report comes back on
  `aos.results.<request>`. The coordinator keeps planning, routing, the budget ledger and the merge;
  it merges each passed attempt's patch into the workdir itself.
- Workers: `aos worker --bus ... [--db postgres://...]` pull jobs under a lease, run each in a
  worktree of the base snapshot commit, append every step to the shared log, and publish the report.
  A killed worker's lease expires; the redelivery resumes the session (`wake`) or restarts it fresh
  when the worktree is gone. Duplicate deliveries of a finished job return the stored report
  (ADR-0029).
- Bus: leased work queue with dead letters and id dedupe; `InMemoryBus` and `JetStreamBus`
  (ADR-0027). Publishing to a `*.dead` subject is refused; a finished request retires its results
  consumer.
- Log: `PgEventLog` behind the same `EventLog` seam (ADR-0028), one conformance suite for all stores.
- Gateway: `aos gateway` holds MCP credentials; workers present a session-scoped signed token and the
  gateway enforces the granted capabilities (ADR-0030). Provider keys stay in each adapter.
- Snapshot commits are pinned under `refs/aos/snapshots/<request>/<n>` while a request runs and
  deleted when it ends, so `git gc` cannot prune a base a worker still needs (ADR-0026).
- Local infra: `deploy/compose.yaml` and `scripts/infra.sh up|down|status|test|urls` (NATS 54222,
  Postgres 55442, loopback only).

Limits: workers must see the repo at the same absolute path as the coordinator (same-path topology;
no snapshot shipping yet); a request that is killed hard leaves its snapshot refs and results consumer
until the next solve or manual cleanup; the NATS and Postgres links carry no TLS configuration of their
own; per-attempt caps in parallel mode stay a known gap; ordering between nodes is the coordinator's,
workers are stateless between jobs.

## Milestones

M0 skeleton + dev harness · M1 aos-llm · M2 single-agent harness, tools and SQLite log (a minimal
Claude Code) · M3 planner, kernel, verifier · M4 router, telemetry, advisor, budgets · M5 aos-kb,
librarian, context assembler · M6 MCP, capabilities, credential proxy · M7 distribution (done, with the limits above) ·
M8 self-hosting: AOS develops AOS from tasks/ and kb/, measured in evals/.

## Dev harness ↔ pipeline mapping (for M8 takeover)

| Dev harness (Claude Code) | AOS pipeline |
|---|---|
| `/aos-plan` + aos-planner | planner |
| `tasks/T-NNNN.json` | TaskNode |
| card `tier`/`effort`/`advisor` | router decision |
| card `scope.read` + `kb_refs` + `context_budget_tokens` | context assembler |
| aos-impl-{haiku,sonnet,opus} | executor |
| Stop hook (verify) + aos-reviewer | verifier (commands, then judge) |
| `/aos-run` retry one tier up | escalation |
| aos-librarian + `kb/routing/log.jsonl` | librarian + telemetry |

`aos card run T-NNNN` (M8 part B, ADR-0031, proposed) runs one card through this mapping: the card
is a one-node plan (no planner call), the card tier is only a floor with `--respect-tier`, and the
runner writes the attempts, status, report and routing row itself; the owner commits.

`aos backlog run` (M8 part C) runs every ready `todo` card as one graph: card deps become node deps,
a blocked card skips only its dependants, `--parallel N` runs cards with disjoint write scopes in
worktrees, and bookkeeping is serialized per card. Project instructions (`CLAUDE.md` or `AGENTS.md`
plus `.claude/rules/*.md` matching the node scope) open every context pack (M8 part A, ADR-0022).
The self-hosting eval (`evals/self/`, arms `aos-self`, `baseline-opus-self`, `reference-self`)
re-does historical cards from their parent commit and checks them with the card's own verify
commands (M8 part D).
