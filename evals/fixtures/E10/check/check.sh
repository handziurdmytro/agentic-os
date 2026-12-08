#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$1"
cp "$here/hidden_shutdown.rs" tests/hidden_shutdown.rs
trap 'rm -f tests/hidden_shutdown.rs' EXIT
cargo test -q --test hidden_shutdown --no-run
for _ in $(seq 200); do
  cargo test -q --test hidden_shutdown -- --test-threads=8
done
