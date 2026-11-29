---
id: adr-0005-markdown-kb-tantivy
type: adr
title: Markdown + frontmatter KB, tantivy index later
summary: The KB is git-tracked markdown with strict frontmatter, linted by scripts; aos-kb will index the same files with tantivy. No vector search until a measured need.
tags: [decision, kb, search]
related: [aos-kb, aos-context]
sources: [kb/README.md, scripts/kb-lint.sh, scripts/kb-index.sh, crates/aos-kb/src/lib.rs::Frontmatter]
status: active
confidence: verified
last_verified: 2026-11-29@0000000
decision: accepted
---
# ADR-0005: Markdown + frontmatter KB, indexed later by tantivy

Date: 2026-11-29 · Decision: accepted · Deciders: owner, founding engineer

## Context
Agents start from an empty context window. They need the why, the invariants and past failures,
cheaply, and the same store must serve the dev harness now and aos-kb/aos-context in M5.

## Decision
- kb/ is markdown with strict YAML frontmatter (kb/README.md), reviewed in git like code.
- `scripts/kb-lint.sh` enforces keys, values, size limits, ids, related ids, source paths and links;
  `scripts/kb-index.sh` generates INDEX.md (≤150 lines).
- aos-kb (M5) parses the same format (`crates/aos-kb/src/lib.rs::Frontmatter`) and indexes it with tantivy (BM25).
- Retrieval order: INDEX → card `kb_refs` → rg/BM25. No embeddings until "Context gaps" in reports rise measurably.

## Consequences
- A format change needs a lint change and an aos-kb change in the same card.
- Frontmatter is a strict YAML subset (one key per line, inline lists) so bash, awk and Rust parse it alike.

## Alternatives considered
- Vector database — opaque, unreviewable diffs, cost before need.
- A wiki outside git — drifts from code, no review.

## Revisit when
The context-gap rate in reports, or eval failures attributable to missing knowledge, exceed a
threshold set in evals/.
