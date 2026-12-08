#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$1"
if grep -rq 'SystemTime::now' src --exclude=clock.rs; then
  echo "SystemTime::now still used outside src/clock.rs" >&2
  exit 1
fi
cp "$here/hidden_clock.rs" tests/hidden_clock.rs
trap 'rm -f tests/hidden_clock.rs' EXIT
cargo test -q --test hidden_clock
