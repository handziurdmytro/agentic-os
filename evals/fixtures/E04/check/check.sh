#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$1"
cp "$here/hidden_fromstr.rs" tests/hidden_fromstr.rs
trap 'rm -f tests/hidden_fromstr.rs' EXIT
cargo test -q --test hidden_fromstr
