---
id: aos-api
type: module
title: aos-api
summary: HTTP + WebSocket front end (axum): submit, stream events, cancel, inspect budgets; a thin translation onto Kernel.
tags: [module, api]
related: [aos-kernel]
sources: [crates/aos-api/src/lib.rs, crates/aos-api/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
---
# aos-api

Seam: binary `aos-api`; lib `ApiConfig` — `crates/aos-api/src/lib.rs`.

## Depends on
- aos-core — types
- aos-kernel — Kernel

## Invariants
- `ApiConfig.bind` is a valid `host:port` (unchecked)
- Never returns or logs the API key (I1) (check: review)
- No business logic; every endpoint maps onto Kernel (check: review)

## Status
M0: ApiConfig + stub main (exits 2). M2+: axum server.
