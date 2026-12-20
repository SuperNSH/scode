#!/usr/bin/env bash
# R-01: cargo test -p scode-app w79 twenty times in a row (the deterministic proptest replays the
# pinned case and the same 1 000 generated cases every run); one summary line per run.
set -uo pipefail
root=${ROOT:-/home/thragg/nsh/scode-wt-w79b-fix}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
export TMPDIR=$HOME/cache/tmp
cd "$root"
summary="$here/logs/unit-w79-twenty.txt"
: > "$summary"
pass=0; fail=0
for i in $(seq -w 1 20); do
  if "$g" "unit-w79-x$i" cargo test --offline -p scode-app --lib w79 -- --test-threads=1; then
    pass=$((pass+1)); echo "run $i: PASS $(grep -h 'test result' "$here/logs/unit-w79-x$i.txt" | tail -1)" >> "$summary"
  else
    fail=$((fail+1)); echo "run $i: FAIL" >> "$summary"
  fi
done
echo "pass=$pass fail=$fail" >> "$summary"
echo done > "$here/logs/unit-w79-twenty-done.txt"
[ "$fail" -eq 0 ]
