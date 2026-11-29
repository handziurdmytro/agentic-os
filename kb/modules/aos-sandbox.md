---
id: aos-sandbox
type: module
title: aos-sandbox
summary: Disposable per-attempt environments: git worktree, landlock/bubblewrap confinement, resource limits. Seam: Sandbox (create, exec, destroy).
tags: [module, sandbox]
related: [invariants]
sources: [crates/aos-sandbox/src/lib.rs, crates/aos-sandbox/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
---
# aos-sandbox

Seam: `Sandbox` — `crates/aos-sandbox/src/lib.rs`.

## Depends on
- aos-core — BoxFuture

## Invariants
- No secrets enter a sandbox (no API key, no MCP tokens) (check: review; M6 test)
- Sandbox death surfaces as a tool error, not a crash (check: M2 tests)
- destroy is idempotent (check: M2 tests)

## Status
M0: trait + spec/exec types. M2: worktree + bubblewrap (bwrap present on the dev host 2026-11-29).

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]` with an M0 `Unimplemented` variant; replace it as real errors appear.
