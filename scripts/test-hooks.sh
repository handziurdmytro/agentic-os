#!/usr/bin/env bash
# Self-tests for .claude/hooks/*: pipes sample hook JSON into each hook inside a throwaway git
# repo and checks exit codes and output. Usage: scripts/test-hooks.sh [-v]
set -uo pipefail
SRC="$(cd "$(dirname "$0")/.." && pwd)"
VERBOSE=${1:-}
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
pass=0; fail=0

mkdir -p "$T/.claude" "$T/tasks/reports" "$T/kb/journal" "$T/crates/demo/src" "$T/crates/other/src"
cp -r "$SRC/.claude/hooks" "$T/.claude/"; cp -r "$SRC/scripts" "$T/"
cat >"$T/tasks/T-9999.json" <<'JSON'
{"id":"T-9999","title":"Hook fixture card","status":"todo","milestone":"M0","kind":"test",
 "goal":"Fixture card for hook tests.","why":"Exercise the hooks.","acceptance":["crates/demo/src/ok exists"],
 "scope":{"read":["crates/demo/**"],"write":["crates/demo/src/**"]},"deps":[],"complexity":1,"risk":"low",
 "tier":"haiku","effort":"low","advisor":false,"context_budget_tokens":5000,"kb_refs":[],
 "verify":["test -f crates/demo/src/ok"],"attempts":[]}
JSON
printf -- '- 2026-11-28 T-0000 first line\n- 2026-11-29 T-9999 fixture line\n' >"$T/kb/journal/2026-11.md"
printf '# KB index\n\n- [x](x.md) — fixture index line\n' >"$T/kb/INDEX.md"
echo '.aos/' >"$T/.gitignore"
echo 'pre-existing' >"$T/crates/other/src/dirty.txt"
git -C "$T" init -q && git -C "$T" add -A && git -C "$T" -c user.name=t -c user.email=t@t commit -qm fixture
echo 'dirty before start' >>"$T/crates/other/src/dirty.txt"   # dirty at start: must not be flagged

export CLAUDE_PROJECT_DIR="$T"
H="$T/.claude/hooks"

# run <name> <expected exit> <expect: regex on stdout+stderr, or '' for empty output> <hook> <json>
run() {
  local name=$1 want=$2 re=$3 hook=$4 json=$5 out code
  out=$(cd "$T" && printf '%s' "$json" | "$H/$hook" 2>&1); code=$?
  local ok=1
  [[ $code == "$want" ]] || ok=0
  if [[ -z $re ]]; then [[ -z $out ]] || ok=0; else grep -Eq -- "$re" <<<"$out" || ok=0; fi
  if ((ok)); then pass=$((pass + 1)); echo "PASS  $hook  $name  (exit $code)"
  else fail=$((fail + 1)); echo "FAIL  $hook  $name  (exit $code, want $want)"; printf '      %s\n' "$out" | head -n 8; fi
  [[ -n $VERBOSE ]] && { echo "      in : $json"; printf '      out: %s\n' "$out" | head -n 4; }
  return 0
}
w() { printf '{"hook_event_name":"PreToolUse","tool_name":"Write","tool_input":{"file_path":"%s","content":"x"}}' "$1"; }

echo "== scope-guard.sh (PreToolUse Edit|Write)"
run "no active task: any path allowed"        0 '' scope-guard.sh "$(w "$T/crates/other/src/lib.rs")"
"$T/scripts/task.sh" start T-9999 >/dev/null
run "in scope.write"                           0 '' scope-guard.sh "$(w "$T/crates/demo/src/lib.rs")"
run "relative path in scope"                   0 '' scope-guard.sh "$(w "crates/demo/src/a.rs")"
run "tasks/** always allowed"                  0 '' scope-guard.sh "$(w "$T/tasks/reports/T-9999.md")"
run "kb/** always allowed"                     0 '' scope-guard.sh "$(w "$T/kb/modules/demo.md")"
run "outside scope blocked"                    2 'outside the write scope of T-9999' scope-guard.sh "$(w "$T/crates/other/src/lib.rs")"
run "Edit tool outside scope blocked"          2 'outside the write scope' scope-guard.sh '{"tool_name":"Edit","tool_input":{"file_path":"'"$T"'/Cargo.toml","old_string":"a","new_string":"b"}}'
run "path traversal blocked"                   2 'outside the write scope' scope-guard.sh "$(w "$T/crates/demo/src/../../other/src/x.rs")"
run "path outside repo blocked"                2 'outside the write scope' scope-guard.sh "$(w "/etc/passwd")"
run "no file_path (other tool) ignored"        0 '' scope-guard.sh '{"tool_name":"Bash","tool_input":{"command":"ls"}}'
echo T-0404 >"$T/.aos/active-task"
run "active card missing blocks"               2 'has no card' scope-guard.sh "$(w "$T/crates/demo/src/lib.rs")"
echo T-9999 >"$T/.aos/active-task"

echo "== rustfmt.sh (PostToolUse Edit|Write)"
printf 'fn  main( ){let x=1;println!("{}",x);}\n' >"$T/crates/demo/src/main.rs"
run "formats .rs file"                         0 '' rustfmt.sh "$(w "$T/crates/demo/src/main.rs")"
if grep -q '^    let x = 1;$' "$T/crates/demo/src/main.rs"; then pass=$((pass + 1)); echo "PASS  rustfmt.sh  file content is formatted"; else fail=$((fail + 1)); echo "FAIL  rustfmt.sh  file not formatted"; fi
printf 'not   rust\n' >"$T/kb/note.md"
run "ignores non-.rs file"                     0 '' rustfmt.sh "$(w "$T/kb/note.md")"
printf 'fn main( {\n' >"$T/crates/demo/src/bad.rs"
run "syntax error reported, exit 2"            2 'rustfmt failed' rustfmt.sh "$(w "$T/crates/demo/src/bad.rs")"
rm -f "$T/crates/demo/src/bad.rs" "$T/kb/note.md"

echo "== session-start.sh (SessionStart)"
run "startup prints index, card, journal"      0 'fixture index line' session-start.sh '{"hook_event_name":"SessionStart","source":"startup"}'
run "shows active card goal+acceptance"        0 'T-9999: Hook fixture card' session-start.sh '{"hook_event_name":"SessionStart","source":"compact"}'
run "shows last journal lines"                 0 'T-9999 fixture line' session-start.sh '{"hook_event_name":"SessionStart","source":"resume"}'
mv "$T/.aos/active-task" "$T/.aos/at.bak"
run "no active card"                           0 'none \(scripts/task.sh status' session-start.sh '{"hook_event_name":"SessionStart","source":"clear"}'
mv "$T/.aos/at.bak" "$T/.aos/active-task"

echo "== impl-stop.sh (implementer Stop / SubagentStop)"
S='{"hook_event_name":"SubagentStop","stop_hook_active":false}'
SA='{"hook_event_name":"SubagentStop","stop_hook_active":true}'
rm -f "$T/crates/demo/src/main.rs"
run "verify fails -> block #1"                 0 '"decision": "block".*|FAILED: test -f crates/demo/src/ok' impl-stop.sh "$S"
run "still failing (active) -> block #2"       0 '"decision": "block"' impl-stop.sh "$SA"
run "still failing (active) -> block #3"       0 '"decision": "block"' impl-stop.sh "$SA"
run "after 3 blocks -> stop allowed"           0 'allowing stop' impl-stop.sh "$SA"
touch "$T/crates/demo/src/ok"
run "verify passes, in-scope + pre-dirty ok"   0 '' impl-stop.sh "$S"
echo 'bash wrote me' >"$T/crates/other/src/sneaky.rs"
run "Bash write outside scope -> block"        0 'SCOPE: files changed outside.*|crates/other/src/sneaky.rs' impl-stop.sh "$S"
rm -f "$T/crates/other/src/sneaky.rs"
echo 'changed again after start' >>"$T/crates/other/src/dirty.txt"
run "pre-dirty file changed again -> block"    0 'crates/other/src/dirty.txt' impl-stop.sh "$S"
rm -f "$T/.aos/active-task"
run "no active card -> no-op"                  0 '' impl-stop.sh "$S"

echo "== kb-stop.sh (Stop)"
K='{"hook_event_name":"Stop","stop_hook_active":false}'
KA='{"hook_event_name":"Stop","stop_hook_active":true}'
git -C "$T" checkout -q -- kb
run "kb unchanged -> no-op"                    0 '' kb-stop.sh "$K"
mkdir -p "$T/kb/gotchas"; printf -- '---\nid: broken\n---\nno fields\n' >"$T/kb/gotchas/broken.md"
run "kb changed, lint fails -> block"          0 '"decision": "block".*|kb-lint' kb-stop.sh "$K"
run "lint fails, stop_hook_active -> allow"    0 'not blocking twice' kb-stop.sh "$KA"
sha=$(git -C "$T" rev-parse --short HEAD)
cat >"$T/kb/gotchas/broken.md" <<MD
---
id: broken
type: gotcha
title: Fixture gotcha
summary: A valid fixture entry.
tags: [test]
related: []
sources: [tasks/T-9999.json]
status: active
confidence: verified
last_verified: 2026-11-29@$sha
---
Symptom → cause → fix.
MD
run "kb changed, lint ok -> INDEX regenerated" 0 '' kb-stop.sh "$K"
if grep -q '\[broken\](gotchas/broken.md)' "$T/kb/INDEX.md"; then pass=$((pass + 1)); echo "PASS  kb-stop.sh  INDEX.md contains the new entry"; else fail=$((fail + 1)); echo "FAIL  kb-stop.sh  INDEX.md not regenerated"; fi

echo
echo "hook tests: $pass passed, $fail failed"
((fail == 0))
