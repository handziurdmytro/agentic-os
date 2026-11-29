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
- Public types crossing a crate boundary: `#[derive(Serialize, Deserialize)]` and a `///` doc comment
  that states the invariant (what is always true of a value of this type). Error enums are exempt
  from Serialize/Deserialize (they carry sources); events record errors as strings.
- Comments are for agents, not people: a doc comment states an invariant, a contract, a unit or a
  non-obvious meaning. No comment that restates a name (`/// The id.`), no narrative or history
  comments. `missing_docs` is off on purpose; type-level invariant docs are checked in review.
- Wire types (Anthropic API, MCP): unknown enum variants deserialize to an `Unknown`/`Other` variant
  via `#[serde(other)]` or keep the raw `serde_json::Value`; unknown fields are never an error
  (`deny_unknown_fields` is forbidden on wire types).
- Tests first. Tests never touch the network: wiremock with fixtures under `crates/<crate>/tests/fixtures/`.
- No `unsafe` without an ADR; crates default to `#![forbid(unsafe_code)]`.
- Use `tracing` for logs; never log request headers or bodies that may contain the API key.
- Prefer the libraries listed in docs/ARCHITECTURE.md; anything else needs a reason in the report.
