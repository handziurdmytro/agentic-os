# AOS — Agent Operating System

AOS is a Rust-based coding agent runtime built around **cost per verified task**. Given a request and a repository, it decomposes work into a DAG of small, independently verifiable subtasks and executes each node on the cheapest model configuration that passes deterministic checks and acceptance verification.

## Core Features

- **DAG Planning & Adaptive Model Routing** — Breaks requests into verifiable task nodes, selects the starting model/effort rung from task complexity (or historical routing statistics), escalates one rung at a time on failed verification, and re-plans if a node exhausts its ladder.
- **Event-Sourced Runtime & Rollback** — Every turn, tool call, approval, verification, and cost is recorded in an append-only event log (SQLite or PostgreSQL). Sessions are stateless projections supporting crash-safe `resume`, live SSE streaming, and workspace + conversation rollback via shadow git checkpoints.
- **Sandboxing & Security Boundaries** — Runs commands in `bubblewrap` confinement by default (no network, writes restricted to the workdir), enforces per-node write scopes, classifies unconfined shell commands by risk with interactive approvals, and caps spend per run via an integer micro-USD `SpendLedger` (reserving worst-case cost before I/O).
- **Token-Budgeted Context & Learned KB** — Indexes repository and per-project markdown knowledge bases with Tantivy BM25, builds hard-budgeted context packs via exact `count_tokens`, and runs a post-round librarian that distills failed attempts into reusable gotcha entries.
- **MCP Integration & Credential Isolation** — Custom MCP client (stdio and streamable HTTP) with per-node capability grants, environment-backed credential injection, automatic secret redaction, and an HMAC-authenticated HTTP gateway (`aos gateway`) so distributed workers never hold MCP secrets.
- **Parallel & Distributed Execution** — Executes non-overlapping nodes concurrently in detached git worktrees (`--parallel N`) or distributes attempts across `aos worker` processes over NATS JetStream + PostgreSQL (`--distributed`).
- **Local Web UI & CLI** — Embedded React/TypeScript control UI (`aos ui`) featuring a live execution state graph, real-time thinking/tool indicators, approval controls, routing analytics, and checkpoint rollback — alongside a full CLI (`solve`, `run`, `resume`, `card run`, `backlog run`, `stats`, `kb`, `mcp`).
- **Measured Optimization & Self-Hosting** — Includes a reproducible evaluation harness (`evals/`) comparing cost per verified task against a single-model baseline, plus self-hosting commands (`aos card run`, `aos backlog run`) to execute repository task cards directly.

## Architecture & Tech Stack

AOS is organized as a **19-crate modular Rust workspace** (edition 2024, `#![forbid(unsafe_code)]`, trait-based async seams, zero network calls in tests via `wiremock`):

```text
request → planner (TaskGraph) → router (policy / stats) → context pack (Tantivy + count_tokens)
       → executor (sandboxed tools + MCP) → verifier (commands + judge) → escalate / merge → librarian
```

- **Backend & Runtime:** Rust, Tokio, Axum, SQLx (SQLite & PostgreSQL), async-nats (JetStream), Tantivy, Reqwest (custom SSE parser), Clap, bubblewrap
- **Frontend (`aos ui`):** React 19, TypeScript, Vite (single-file bundle embedded in the binary), SCSS Modules
- **Docs & ADRs:** See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), [kb/INDEX.md](kb/INDEX.md), and [crates/aos-cli/README.md](crates/aos-cli/README.md)

## Quick Start

```bash
export ANTHROPIC_API_KEY="sk-ant-..."

# Build frontend + binary and launch the local web UI on http://127.0.0.1:7700
task run

# Or run from the CLI
cargo build -p aos-cli
target/debug/aos-cli solve "add a health endpoint" --workdir /path/to/repo
```

Run the full quality gate (formatting, clippy `-D warnings`, rustdoc, tests, KB lint, frontend checks):

```bash
task check
```
