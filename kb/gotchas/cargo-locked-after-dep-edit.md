---
id: cargo-locked-after-dep-edit
type: gotcha
title: check.sh fails after a dependency edit until Cargo.lock is refreshed
summary: Adding workspace deps then running scripts/check.sh fails with a lock error; run a plain cargo check first so Cargo.lock is updated, then commit it.
tags: [gotcha, cargo, tooling]
related: [aos-llm]
sources: [scripts/check.sh, tasks/reports/T-0001.md, tasks/reports/T-0036.md, T-0036]
status: active
confidence: verified
last_verified: 2026-11-30@859b2bb
---
**Symptom:** after editing `Cargo.toml` (workspace or crate dependencies), `scripts/check.sh` fails
in its cargo steps with a message that the lock file needs to be updated, although `cargo check` alone works.

**Cause:** `check.sh` runs clippy and test with `--locked`, which refuses to modify `Cargo.lock`.
The dependency edit has not been written to the lock yet.

**Fix:** run a plain `cargo check -p <crate>` (or `cargo check --workspace`) once so cargo rewrites
`Cargo.lock`, review the lock diff, then run `scripts/check.sh`. Commit `Cargo.lock` with the card.

**Detect earlier:** the implementer runs `scripts/check.sh` as its last step after any dependency
change; the card's verify list should include `cargo check` before the lint gate.

**Verified 2026-11-30 (T-0036):** the fix holds. After a plain `cargo check --workspace --all-targets`,
`cargo check --workspace --all-targets --locked` and `scripts/check.sh` pass with the refreshed lock.
The failure symptom itself was not reproduced in that run.
