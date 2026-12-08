#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$1"
cp "$here/hidden_retry.rs" tests/hidden_retry.rs
trap 'rm -f tests/hidden_retry.rs' EXIT
cargo test -q --test hidden_retry
