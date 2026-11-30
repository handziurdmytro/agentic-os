#!/usr/bin/env bash
# Full gate: rustfmt --check, clippy -D warnings, tests. With --all also lints kb/, validates
# task cards and runs the hook self-tests.
set -euo pipefail
cd "$(dirname "$0")/.."
echo "== cargo fmt --check"; cargo fmt --all -- --check
echo "== cargo clippy"; cargo clippy --workspace --all-targets --locked -- -D warnings
echo "== cargo test"; cargo test --workspace --locked --quiet
echo "== cargo test aos-model fake"; cargo test -p aos-model --features fake --locked --quiet
if [[ ${1:-} == --all ]]; then
  echo "== kb-lint"; scripts/kb-lint.sh
  echo "== task validate"; scripts/task.sh validate
  echo "== hook tests"; scripts/test-hooks.sh
fi
echo "check.sh: OK"
