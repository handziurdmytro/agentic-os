#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$1"
cp "$here/hidden_registry.rs" tests/hidden_registry.rs
trap 'rm -f tests/hidden_registry.rs' EXIT
cargo clippy -q -- -D clippy::await_holding_lock
cargo test -q --test hidden_registry
