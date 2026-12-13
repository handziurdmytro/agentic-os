#!/usr/bin/env bash
set -euo pipefail

lint="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/comment-lint.sh"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
repo="$tmp/repo"
mkdir -p "$repo/crates/x/src" "$repo/crates/x/tests"
fail=0

base=$'/// Adds.\n/// More docs.\npub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}'
git_c() {
  git -C "$repo" -c user.name=t -c user.email=t@t "$@"
}

git -C "$repo" init -q
printf '%s\n' "$base" >"$repo/crates/x/src/lib.rs"
printf '%s\n' 'fn it() {}' >"$repo/crates/x/tests/t.rs"
git_c add -A
git_c commit -q -m base

run() {
  local rc=0
  (cd "$repo" && "$lint" "$@") >/dev/null 2>&1 || rc=$?
  echo "$rc"
}

expect() {
  if [[ $2 != "$3" ]]; then
    echo "FAIL: $1 (want $2, got $3)"
    fail=1
  fi
}

reset() {
  git_c checkout -q HEAD -- .
  git_c clean -fdq
}

lint_case() {
  printf '%s\n' "$3" >"$repo/crates/x/src/lib.rs"
  expect "$1" "$2" "$(run)"
}

lint_case "clean code" 0 'pub fn a() {}'
lint_case "url string" 0 'pub const U: &str = "http://x";'
lint_case "glob string" 0 'pub const G: &str = "**/*.rs";'
lint_case "doc comment" 1 $'/// Docs.\npub fn a() {}'
lint_case "empty doc line" 1 $'///\npub fn a() {}'
lint_case "plain comment" 1 $'// x\npub fn a() {}'
lint_case "inner doc comment" 1 $'//! x\npub fn a() {}'
lint_case "quad slash comment" 1 $'//// x\npub fn a() {}'
lint_case "trailing comment" 1 'fn f() {} // t'
lint_case "block comment" 1 $'/* x */\npub fn a() {}'
lint_case "doc attribute" 1 $'#[doc = "x"]\npub fn a() {}'
lint_case "inner doc attribute" 1 $'#![doc = "x"]\npub fn a() {}'

reset

printf '%s\n' $'/// Adds.\npub fn add(a:i32,b:i32)->i32{\n a+b }' >"$repo/crates/x/src/lib.rs"
expect "same-code reflow and doc removal" 0 "$(run --same-code crates)"
reset

printf '%s\n' $'/// Adds.\n/// More docs.\npub fn sum(a: i32, b: i32) -> i32 {\n    a + b\n}' >"$repo/crates/x/src/lib.rs"
expect "same-code rename" 1 "$(run --same-code crates)"
reset

printf '%s\n' 'pub fn n() {}' >"$repo/crates/x/src/new.rs"
expect "same-code untracked file" 1 "$(run --same-code crates)"
reset

expect "same-code clean tree" 0 "$(run --same-code crates)"

if [[ $fail -ne 0 ]]; then
  exit 1
fi
echo "test-comment-lint: OK"
