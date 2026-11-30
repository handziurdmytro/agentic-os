---
id: feature-gated-tests-skipped-by-workspace
type: gotcha
title: Feature-gated tests never run under the workspace gate
summary: cargo test and clippy --workspace skip tests behind a crate feature that no workspace crate enables, so the gate stays green. Run such features explicitly in scripts/check.sh.
tags: [gotcha, cargo, testing, tooling, aos-model]
related: [aos-model, trait-seam]
sources: [scripts/check.sh, crates/aos-model/src/fake.rs::tests, crates/aos-model/tests/seam.rs, tasks/T-0026.json, tasks/reports/T-0026.md]
status: active
confidence: verified
last_verified: 2026-11-30@7005f9a
---
**Symptom:** `scripts/check.sh` passes, yet tests in a `#[cfg(feature = "...")]` module or a
`required-features` integration test never execute. The `fake::tests` module in aos-model was
invisible to the gate until T-0026 added a separate step.

**Cause:** `cargo test --workspace` and `cargo clippy --workspace --all-targets` build each crate
with the features that workspace members enable. No workspace crate enables aos-model's `fake`
feature, so the gated code is not compiled, and its tests are not listed or run.

**Fix:** keep an explicit step per gated feature in `scripts/check.sh`, for example
`cargo test -p aos-model --features fake --locked --quiet`. Add the same to the card's verify list.

**Detect earlier:** `cargo test -p <crate> --features <f> -- --list` must show the expected test
names. A card that adds gated tests should name them in its verify list (T-0026 did, with a count
check on `fake::tests::`).
