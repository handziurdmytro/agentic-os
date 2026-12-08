#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$1"
cp "$here/hidden_errors.rs" tests/hidden_errors.rs
trap 'rm -f tests/hidden_errors.rs' EXIT
cargo clippy -q -- -D clippy::unwrap_used
cargo test -q --test hidden_errors
