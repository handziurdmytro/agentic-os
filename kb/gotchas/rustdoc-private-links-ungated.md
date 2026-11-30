---
id: rustdoc-private-links-ungated
type: gotcha
title: Intra-doc links to private items pass the gate
summary: A public doc comment linking to a private fn (rustdoc warning) passes scripts/check.sh, because the gate runs clippy and tests but not cargo doc. Run cargo doc -p <crate> --no-deps to see it.
tags: [gotcha, rust, rustdoc, gate, aos-llm]
related: [aos-llm-batch, aos-llm]
sources: [crates/aos-llm/src/batch.rs::BatchClient, crates/aos-llm/src/cost.rs::PRICE_TABLE_VERSION, scripts/check.sh, tasks/reports/T-0022.md]
status: active
confidence: verified
last_verified: 2026-11-30@47eb8a1
---
**Symptom:** `cargo doc -p aos-llm --no-deps` prints `public documentation for BatchClient links to
private item validate_requests` (and the same for `PRICE_TABLE_VERSION` linking to `PRICE_TABLE`).
`scripts/check.sh` still prints `OK`.

**Cause:** rustdoc is not part of the gate. `scripts/check.sh` runs `cargo fmt --check`, clippy with
`-D warnings` and `cargo test`. Clippy does not check intra-doc links to private items, so the
warning is only printed by rustdoc. Found by T-0022 (reviewer note), reproduced by the librarian on
2026-11-30 at 47eb8a1.

**Fix:** write a link to a private item as plain code (`` `validate_requests` ``), or make the target
public. Do not add a crate-level `#![deny(rustdoc::private_intra_doc_links)]` without first fixing the
two existing warnings.

**Detect earlier:** run `cargo doc -p aos-llm --no-deps` after editing a doc comment that links with
`[...]`. A gate step for `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps` would catch it in
`scripts/check.sh`; that change is not made yet.
