---
id: serde-unit-unknown-variant-rewrites-value
type: gotcha
title: Unknown unit variant rewrites an echoed string to its variant name
summary: A #[serde(other)] unit Unknown variant re-serializes as "Unknown", so a read-then-write cache_control ttl changed. Hold Unknown(String) with hand-written serde; guard with is_sendable.
tags: [gotcha, serde, api, aos-llm, compatibility, cache]
related: [forward-compatible-serde, aos-llm-wire, aos-llm-request, api-cache-invalidators]
sources: [crates/aos-llm/src/types/cache.rs::CacheTtl, crates/aos-llm/src/types/cache.rs::CacheKind, crates/aos-llm/src/types/cache.rs::tests::unknown_ttl_round_trips_verbatim, crates/aos-llm/src/types/content.rs::tests::text_block_unknown_ttl_round_trips, tasks/T-0017.json, tasks/T-0027.json]
status: active
confidence: verified
last_verified: 2026-11-30@b59ef93
---
**Symptom:** A `cache_control` with an unrecognised ttl (e.g. `"24h"`) read from the API or the event log
came back as `"Unknown"` after a deserialize-then-serialize step. The stored record no longer matched what
the API sent.

**Cause:** `CacheTtl` and `CacheKind` had a unit `Unknown` variant. Serde's derived `Serialize` writes a
unit variant by its name, so the received string was lost. The fallback was meant to absorb unknown values
on read, not to change them on write.

**Fix:** Make the variant carry the received string: `Unknown(String)`, with hand-written string serde
that maps `"5m"`/`"1h"` (`"ephemeral"`) to the known variants and writes `Unknown(s)` back as `s`
(`cache.rs::CacheTtl`, `cache.rs::CacheKind`). Such types are no longer `Copy`. Keep `is_sendable`
false for every `Unknown` so the value never reaches a request.

**Detect earlier:** A round-trip test that feeds an unknown string through deserialize and serialize and
asserts equal JSON, for every type with a string-valued fallback:
`cache.rs::tests::unknown_ttl_round_trips_verbatim`, `content.rs::tests::text_block_unknown_ttl_round_trips`.
Accepted exception (T-0037): `event.rs::RunEndReason::Unknown` stays a unit variant; it re-serializes as "unknown", which is acceptable only because events are never rewritten (`event.rs::Event`).
