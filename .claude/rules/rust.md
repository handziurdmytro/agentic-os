---
paths:
  - "**/*.rs"
  - "**/Cargo.toml"
---
# Rust rules

- Edition 2024, toolchain pinned in `rust-toolchain.toml`. Workspace lints live in the root
  `Cargo.toml` (`[workspace.lints]`); every crate has `[lints] workspace = true`.
- `scripts/check.sh` must pass before a card goes to review: `cargo fmt --check`,
  `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- Errors: one `thiserror` enum per crate (`crate::Error`), `pub type Result<T> = std::result::Result<T, Error>`.
  No `unwrap()`/`expect()`/`panic!` outside `#[cfg(test)]`, `tests/`, `examples/` and `main.rs`.
- Dependency direction: every crate may depend on `aos-core`; `aos-core` depends on nothing with I/O
  or an async runtime. No dependency cycles. A new inter-crate edge needs a line in the module card.
- Trait seams that may become network boundaries are dyn-compatible: methods return
  `aos_core::BoxFuture<'_, Result<T>>` (see kb/decisions/ADR-0007).
- Public types crossing a crate boundary: `#[derive(Serialize, Deserialize)]`. Error enums are
  exempt (they carry sources); events record errors as strings.
- Comments are for agents only. No plain `//` comments anywhere in `crates/` (tests included) and
  no `//!` module or crate docs; orientation lives in `kb/modules/<crate>.md`. Content worth
  keeping goes into a `///` on the item or, through the report's KB notes, into kb/.
- A `///` doc comment exists only when it carries what the name, signature, types and tests do
  not: an invariant, a contract (pre/postcondition, ordering, idempotence), a unit, or a hazard.
  One or two terse lines; no prose, no restating the name or type, no history. A doc that
  contradicts the code is fixed to match the code.
- Each invariant ends with its enforcement: `(test: <path>::<name>)` or `(unchecked)`. `<path>` is
  the test file relative to the crate root (`src/spend.rs`), or to the repo root when it starts
  with `crates/`; `<name>` is the module path ending in the test fn (`tests::cap_holds`); several
  references are comma-separated; a reference stays on one line. `(unchecked)` means "no test
  cited", not "no test exists": cite a test you know exercises the claim, otherwise write
  `(unchecked)`. Never search the whole workspace to prove a test is absent.
- `compile_fail` doctests that pin privacy are tests and stay. `missing_docs` is off on purpose.
- `scripts/comment-lint.sh [paths]` (run by `scripts/check.sh`) fails on `//`, `//!`, `////`,
  trailing and block comments, and on a `(test: ...)` reference that does not resolve.
- Wire types (Anthropic API, MCP): unknown enum variants deserialize to an `Unknown`/`Other` variant
  via `#[serde(other)]` or keep the raw `serde_json::Value`; unknown fields are never an error
  (`deny_unknown_fields` is forbidden on wire types).
- Tests first. Tests never touch the network: wiremock with fixtures under `crates/<crate>/tests/fixtures/`.
- No `unsafe` without an ADR; crates default to `#![forbid(unsafe_code)]`.
- Use `tracing` for logs; never log request headers or bodies that may contain the API key.
- Prefer the libraries listed in docs/ARCHITECTURE.md; anything else needs a reason in the report.
