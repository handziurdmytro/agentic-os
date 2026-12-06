---
id: tokio-select-macros-feature
type: gotcha
title: tokio::select! fails to compile without the macros feature
summary: tokio::select! needs tokio's macros feature in [dependencies]; sync and time do not enable it and a dev-dependency copy does not help the library. Add macros to the normal dependency.
tags: [gotcha, rust, tokio, cargo]
related: [aos-harness, cancel-at-boundaries]
sources: [crates/aos-harness/Cargo.toml, crates/aos-harness/src/agent.rs, tasks/reports/T-0068.md]
status: active
confidence: verified
last_verified: 2026-12-06@721bf18
---
**Symptom:** the crate fails to compile at the first `tokio::select!`, although `tokio` with `sync` and
`time` is already a dependency.

**Cause:** the `select!` macro is behind tokio's `macros` feature. The harness had `macros` only in
dev-dependencies, so the library build did not have it. The T-0068 card named only `sync`.

**Fix:** add `macros` to the normal `[dependencies]` entry of the crate, as
`crates/aos-harness/Cargo.toml` does (`features = ["time", "sync", "macros"]`).

**Detect earlier:** run `cargo check -p <crate>` (library, no dev-dependencies) right after the first
`select!` is written. `cargo test` can pass while the library build fails, because dev-dependencies
enable the feature for test targets.
