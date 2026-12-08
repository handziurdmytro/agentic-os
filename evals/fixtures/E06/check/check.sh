#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$1"
cp "$here/hidden_sse.rs" tests/hidden_sse.rs
trap 'rm -f tests/hidden_sse.rs' EXIT
cargo test -q --test hidden_sse
