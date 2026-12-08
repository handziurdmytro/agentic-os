#!/usr/bin/env bash
set -euo pipefail
cd "$1"
cargo test -q
if grep -rqw parse_cfg src tests; then
  echo "parse_cfg still present" >&2
  exit 1
fi
