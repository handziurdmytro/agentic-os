---
id: aos-tools
type: module
title: aos-tools
summary: Model-callable tools with Risk (ReadOnly|Reversible|Irreversible): fs read/edit with staleness check, bash in sandbox, search, git; MCP via rmcp. Seam: Tool.
tags: [module, tools]
related: [aos-sandbox, aos-harness]
sources: [crates/aos-tools/src/lib.rs, crates/aos-tools/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
---
# aos-tools

Seam: `Tool` (spec, execute) — `crates/aos-tools/src/lib.rs`.

## Depends on
- aos-core — BoxFuture
- aos-sandbox — SandboxId in ToolContext

## Invariants
- A tool set is fixed for a whole node conversation (cache invariant I8) (check: harness, M2)
- Edits fail if the file changed since it was read (check: M2 tests)
- Tool failures return is_error tool_result, never an AOS error (check: M2 tests)

## Status
M0: trait + types. M2: built-in tools. M6: MCP client (rmcp, stateless spec 2026-07-28).

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]` with an M0 `Unimplemented` variant; replace it as real errors appear.
