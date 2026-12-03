#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
echo "== comment lint"; scripts/comment-lint.sh crates
echo "== cargo fmt --check"; cargo fmt --all -- --check
echo "== cargo clippy"; cargo clippy --workspace --all-targets --locked -- -D warnings
echo "== cargo doc"; RUSTDOCFLAGS='-D warnings' cargo doc --workspace --no-deps --locked
echo "== cargo test"; cargo test --workspace --locked --quiet
echo "== cargo test aos-model fake"; cargo test -p aos-model --features fake --locked --quiet
if [[ ${1:-} == --all ]]; then
  echo "== kb-lint"; scripts/kb-lint.sh
  echo "== task validate"; scripts/task.sh validate
  echo "== hook tests"; scripts/test-hooks.sh
  echo "== comment lint self-test"; scripts/test-comment-lint.sh
fi
echo "check.sh: OK"
