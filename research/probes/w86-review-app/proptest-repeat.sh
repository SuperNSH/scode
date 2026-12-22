#!/usr/bin/env bash
# The deterministic proptests (W79b one-document-per-path, W83 permutation; TESTS= overrides the
# list) N times each from this worktree's scode-app crate directory (the persisted regression file
# is compared before and after, never rewritten by this script).
set -uo pipefail
N=${1:-5}
root=${ROOT:-$HOME/cache/w86-review-app-head}
here=$(cd "$(dirname "$0")" && pwd)
T=${CARGO_TARGET_DIR:-/home/thragg/cache/w86-review-app-target}
export TMPDIR=$HOME/cache/tmp
log="$here/logs/proptest-repeat.txt"
: > "$log"
bin=$(ls -t "$T"/debug/build/scode-app/*/out/scode_app-* "$T"/debug/deps/scode_app-* 2>/dev/null | while read -r f; do [ -x "$f" ] && [ "${f##*.}" != "d" ] && echo "$f" && break; done)
[ -n "$bin" ] || { echo "no scode-app lib test binary under $T" >> "$log"; exit 2; }
echo "binary=$bin ($(stat -c %y "$bin"))" >> "$log"
export CARGO_MANIFEST_DIR="$root/crates/scode-app"
cd "$root/crates/scode-app"
before=$(sha256sum proptest-regressions/poll.txt | cut -c1-16)
echo "pinned file sha256[0..16]=$before lines=$(wc -l < proptest-regressions/poll.txt)" >> "$log"
total_pass=0; total_fail=0
for test in ${TESTS:-w79_random_rename_batches_keep_one_document_per_path w83_random_rename_batches_land_the_same_under_any_permutation}; do
  pass=0; fail=0
  for i in $(seq 1 "$N"); do
    started=$(date +%s)
    out=$("$bin" "$test" --test-threads 1 2>&1); rc=$?
    took=$(( $(date +%s) - started ))
    if [ $rc -eq 0 ]; then pass=$((pass+1)); verdict=PASS; else fail=$((fail+1)); verdict=FAIL; fi
    echo "$test run $i: $verdict rc=$rc took=${took}s $(echo "$out" | grep -E 'minimal failing input|test result' | head -2 | tr '\n' ' ')" >> "$log"
    echo "$out" | grep -A 12 'minimal failing input' | head -14 >> "$log"
  done
  echo "$test TOTAL runs=$N pass=$pass fail=$fail" >> "$log"
  total_pass=$((total_pass+pass)); total_fail=$((total_fail+fail))
done
after=$(sha256sum proptest-regressions/poll.txt | cut -c1-16)
echo "pinned file after sha256[0..16]=$after lines=$(wc -l < proptest-regressions/poll.txt)" >> "$log"
echo "TOTAL pass=$total_pass fail=$total_fail" >> "$log"
[ "$total_fail" -eq 0 ]
