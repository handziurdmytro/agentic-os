---
id: aos-cli
type: module
title: aos-cli
summary: Terminal client (ratatui): submit a request, watch the graph and per-node spend live, inspect events; in-process kernel or remote aos-api.
tags: [module, cli]
related: [aos-kernel, aos-api]
sources: [crates/aos-cli/src/lib.rs, crates/aos-cli/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
---
# aos-cli

Seam: binary `aos-cli`; lib `Target` — `crates/aos-cli/src/lib.rs`.

## Depends on
- aos-core — types
- aos-kernel — in-process mode

## Invariants
- Never prints the API key (I1) (check: review)

## Status
M0: Target + stub main (exits 2). M2+: TUI.
