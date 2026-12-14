#!/usr/bin/env bash
set -euo pipefail

if [ $# -eq 0 ]; then
  echo "usage: evals/summary.sh evals/results/<file>.jsonl [more files]" >&2
  exit 2
fi

rows="$(cat "$@" | jq -c 'select(type == "object")' | jq -s '.')"

jq -r '
  def wilson($v; $n):
    if $n == 0 then [0, 0] else
      (1.96) as $z | ($v / $n) as $p
      | (1 + $z * $z / $n) as $d
      | (($p + $z * $z / (2 * $n)) / $d) as $c
      | ($z * (($p * (1 - $p) / $n + $z * $z / (4 * $n * $n)) | sqrt) / $d) as $h
      | [($c - $h), ($c + $h)]
    end;
  def median: sort | if length == 0 then 0 elif length % 2 == 1 then .[length / 2 | floor] else (.[length / 2 - 1] + .[length / 2]) / 2 end;
  def armstat:
    (length) as $n | (map(select(.verified)) | length) as $v | (map(.cost_usd) | add // 0) as $c
    | wilson($v; $n) as $w
    | ["ARM", .[0].arm, $n, $v, ($v / $n * 100), ($w[0] * 100), ($w[1] * 100), $c, (if $v > 0 then $c / $v else -1 end), (map(.wall_s) | median)] | @tsv;
  (group_by(.arm)[] | armstat),
  (group_by(.task)[] | . as $t | ($t | group_by(.arm)[]
     | ["TASK", $t[0].task, .[0].arm, (map(select(.verified)) | length), length, ((map(.cost_usd) | add) / length)] | @tsv)),
  ([.[] | select(.arm | startswith("aos")) | (.attempts // [])[]] | group_by([.model, (.effort // "none")])[]
     | ["ATT", .[0].model, (.[0].effort // "none"), length, ((map(select(.passed)) | length) / length * 100), ((map(.cost) | add) / length / 1000000)] | @tsv),
  (group_by(.arm) as $g | if ($g | length) >= 2 then
      ($g | map(map(.task) | unique) | reduce .[1:][] as $s (.[0]; map(select(. as $x | $s | index($x))))) as $common
      | ["COMMON", ($common | join(","))] | @tsv,
        ($g[] | map(select(.task as $t | $common | index($t)))
          | if length == 0 then empty else
            (length) as $n | (map(select(.verified)) | length) as $v | (map(.cost_usd) | add // 0) as $c
            | ["COMMONARM", .[0].arm, $n, $v, $c, (if $v > 0 then $c / $v else -1 end)] | @tsv end)
    else empty end)
' <<< "$rows" | awk -F'\t' '
  function money(x) { return x < 0 ? "n/a" : sprintf("$%.4f", x) }
  $1 == "ARM" {
    if (!ha++) { print "per arm"; printf "%-16s %5s %9s %8s %-17s %10s %12s %9s\n", "arm", "runs", "verified", "rate", "wilson 95%", "total", "per verified", "wall med" }
    printf "%-16s %5d %9d %7.0f%% [%5.1f%%, %5.1f%%] %10s %12s %8.0fs\n", $2, $3, $4, $5, $6, $7, money($8), money($9), $10
  }
  $1 == "TASK" {
    if (!ht++) { print ""; print "per task (verified/runs, mean cost per run)"; printf "%-6s %-16s %9s %10s\n", "task", "arm", "verified", "mean cost" }
    printf "%-6s %-16s %5d/%-3d %10s\n", $2, $3, $4, $5, money($6)
  }
  $1 == "ATT" {
    if (!hx++) { print ""; print "aos attempts by model and effort"; printf "%-22s %-8s %6s %10s %10s\n", "model", "effort", "count", "pass rate", "mean cost" }
    printf "%-22s %-8s %6d %9.0f%% %10s\n", $2, $3, $4, $5, money($6)
  }
  $1 == "COMMON" { print ""; print "common tasks: " $2 }
  $1 == "COMMONARM" {
    printf "  %-16s runs %d  verified %d  total %s  cost per verified %s\n", $2, $3, $4, money($5), money($6)
  }
'
