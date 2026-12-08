#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$1"
cp "$here/hidden_serde.rs" tests/hidden_serde.rs
trap 'rm -f tests/hidden_serde.rs' EXIT
cargo test -q --test hidden_serde
