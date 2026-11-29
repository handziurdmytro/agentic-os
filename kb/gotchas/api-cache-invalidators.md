---
id: api-cache-invalidators
type: gotcha
title: Prompt cache silently invalidated
summary: Adding/removing tools, changing top-level effort, switching model or speed invalidates the cache; check usage.cache_read_input_tokens. Per-message effort (beta) avoids the effort reset.
tags: [gotcha, api, caching, cost]
related: [aos-harness, adr-0004-routing-ladder]
sources: [anthropic-api-reference-2026-11-03, docs/ARCHITECTURE.md]
status: active
confidence: inferred
last_verified: 2026-11-29@0000000
---
**Symptom:** `usage.cache_read_input_tokens` stays 0 across turns; costs ~10× expected input.

**Cause:** caching is a byte-exact prefix match (render order tools → system → messages), per model.
Changing tools, top-level effort, model or fast-mode speed mid-conversation resets it; so does any
volatile byte (timestamps, unsorted JSON) before a breakpoint. The minimum cacheable prefix is
model-dependent (512–4096 tokens); shorter prefixes silently do not cache.

**Fix:** fixed tools and effort per node (invariant I8); deterministic serialization; breakpoints
after tools (1h TTL) and at the latest message. A mid-conversation system message carrying
`output_config.effort` (beta `mid-conversation-output-config-2026-07-01`) changes effort without a reset.

**Detect earlier:** harness telemetry alarm when cache_read is 0 on turn ≥2 of a node.
