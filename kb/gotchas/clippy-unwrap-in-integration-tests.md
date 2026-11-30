---
id: clippy-unwrap-in-integration-tests
type: gotcha
title: clippy unwrap_used fails integration test files
summary: New tests/*.rs files fail clippy -D warnings on unwrap(), expect() or panic!, because workspace lints apply to integration tests; add a file-level #![allow(...)] as the test files do.
tags: [gotcha, rust, clippy, tests]
related: [aos-llm, aos-llm-stream, aos-llm-transport, aos-sandbox]
sources: [crates/aos-llm/tests/stream_fixtures.rs, crates/aos-sandbox/tests/bwrap.rs, tasks/reports/T-0010.md, tasks/reports/T-0047.md, .claude/rules/rust.md]
status: active
confidence: verified
last_verified: 2026-11-30@7dbc936
---
# clippy unwrap_used fails integration test files

Symptom: `cargo clippy -p <crate> --all-targets -- -D warnings` fails on `unwrap()`, `expect()` or
`panic!` inside a new `crates/<crate>/tests/*.rs` file, although the rule text allows them in `tests/`.

Cause: the workspace lints deny `clippy::unwrap_used`, `clippy::expect_used` and `clippy::panic`
(invariant I4). The rule in `.claude/rules/rust.md` exempts `tests/`, but the lints still fire on
integration test files (inferred: each file under `tests/` is its own crate, so the `#[cfg(test)]`
exemption does not reach it).

Fix: put the allow at the top of the test file, as `crates/aos-llm/tests/stream_fixtures.rs` does
(unwrap and expect only) and `crates/aos-sandbox/tests/bwrap.rs` does (with `clippy::panic` too):

    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

Detect earlier: run `cargo clippy -p <crate> --all-targets -- -D warnings` after writing the first
integration test, before the card reaches review.
