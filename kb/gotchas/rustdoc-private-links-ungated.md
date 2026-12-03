---
id: rustdoc-private-links-ungated
type: gotcha
title: Intra-doc links to private items pass the gate
summary: Resolved by T-0065: scripts/check.sh runs cargo doc with RUSTDOCFLAGS -D warnings, so a public doc linking to a private item now fails the gate. Kept for history; do not reintroduce.
tags: [gotcha, rust, rustdoc, gate, aos-llm]
related: [aos-llm-batch, aos-llm]
sources: [crates/aos-llm/src/batch.rs::BatchClient, crates/aos-llm/src/cost.rs::PRICE_TABLE_VERSION, scripts/check.sh, tasks/reports/T-0022.md, tasks/reports/T-0065.md]
status: deprecated
confidence: verified
last_verified: 2026-12-04@4ab355f
---
**Symptom:** `cargo doc -p aos-llm --no-deps` prints `public documentation for BatchClient links to
private item validate_requests` (and the same for `PRICE_TABLE_VERSION` linking to `PRICE_TABLE`).
`scripts/check.sh` still printed `OK` before T-0065.

**Cause:** rustdoc was not part of the gate. `scripts/check.sh` ran `cargo fmt --check`, clippy with
`-D warnings` and `cargo test`. Clippy does not check intra-doc links to private items, so the
warning was only printed by rustdoc. Found by T-0022 (reviewer note), reproduced by the librarian on
2026-11-30 at 47eb8a1.

**Resolved:** T-0065 (2026-12-04) added `RUSTDOCFLAGS='-D warnings' cargo doc --workspace --no-deps --locked`
to `scripts/check.sh` (between clippy and test). Private intra-doc links now fail the gate.

**Fix:** write a link to a private item as plain code (`` `validate_requests` ``), or make the target
public.

**Detect earlier:** `scripts/check.sh` runs the cargo doc step with `-D warnings` (since T-0065). To
catch it before the full gate, run `RUSTDOCFLAGS='-D warnings' cargo doc -p <crate> --no-deps` after
editing a doc comment that links with `[...]`.
