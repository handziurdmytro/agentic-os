---
id: aos-context
type: module
title: aos-context
summary: Builds the ContextPack (card, KB entries, file slices) for one attempt under a hard token budget, without a model. Seams: ContextAssembler, TokenCounter.
tags: [module, context]
related: [aos-kb, adr-0005-markdown-kb-tantivy]
sources: [crates/aos-context/src/lib.rs, crates/aos-context/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-12-04@4ab355f
---
# aos-context

Seam: `ContextAssembler`, `TokenCounter` — `crates/aos-context/src/lib.rs`.

## Depends on
- aos-core — TaskNode, BoxFuture
- aos-kb — KB entries for kb_refs

## Invariants
- pack.tokens <= budget, always (check: M5 tests)
- When a pack would exceed the budget it is trimmed, or refused so the router escalates (inferred from the removed M0 header; docs/ARCHITECTURE.md routing flow says "trim or escalate")
- Tokens measured with count_tokens, never characters (I12) (check: TokenCounter seam)
- Stable item order (cacheable prefix) (check: M5 tests)

## Status
M0: traits + ContextPack. M5: implementation. TokenCounter is wired to aos-llm in the kernel, keeping aos-context free of aos-llm.

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]` with an M0 `Unimplemented` variant; replace it as real errors appear.
