---
id: aos-kb
type: module
title: aos-kb
summary: Read, search and update kb/ (markdown + strict frontmatter) with a tantivy index; writes go propose → commit. Seam: KnowledgeBase.
tags: [module, kb]
related: [adr-0005-markdown-kb-tantivy, aos-context]
sources: [crates/aos-kb/src/lib.rs, crates/aos-kb/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
---
# aos-kb

Seam: `KnowledgeBase` (search, propose, commit) — `crates/aos-kb/src/lib.rs`.

## Depends on
- aos-core — BoxFuture

## Invariants
- Accepts exactly the format scripts/kb-lint.sh accepts (check: M5 test running kb-lint on aos-kb output)
- Frontmatter fields mirror kb/README.md (check: src/lib.rs::Frontmatter)

## Status
M0: trait + Frontmatter types. M5: parser, tantivy index, librarian integration.

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]` with an M0 `Unimplemented` variant; replace it as real errors appear.
