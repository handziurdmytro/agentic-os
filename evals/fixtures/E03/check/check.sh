#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$1"
cp "$here/hidden_ring.rs" tests/hidden_ring.rs
trap 'rm -f tests/hidden_ring.rs' EXIT
cargo test -q --test hidden_ring
