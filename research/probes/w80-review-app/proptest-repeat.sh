#!/usr/bin/env bash
# Runs the W79 one-document-per-path proptest N times with a fresh RNG each (the
# persisted failure file is deleted before every run), from the pinned HEAD worktree's
# scode-app crate directory so nothing lands in the main checkout.
set -uo pipefail
N=${1:-20}
root=${ROOT:-/home/thragg/cache/w80-review-app-head}
here=$(cd "$(dirname "$0")" && pwd)
T=${CARGO_TARGET_DIR:-$HOME/cache/w80-review-target}
export TMPDIR=$HOME/cache/tmp
log="$here/logs/proptest-repeat.txt"
: > "$log"
bin=$(ls -t "$T"/debug/build/scode-app/*/out/scode_app-* "$T"/debug/deps/scode_app-* 2>/dev/null | while read -r f; do [ -x "$f" ] && [ "${f##*.}" != "d" ] && echo "$f" && break; done)
[ -n "$bin" ] || { echo "no scode-app lib test binary under $T" >> "$log"; exit 2; }
echo "binary=$bin ($(stat -c %y "$bin"))" >> "$log"
export CARGO_MANIFEST_DIR="$root/crates/scode-app"
cd "$root/crates/scode-app"
pass=0; fail=0
for i in $(seq 1 "$N"); do
  rm -f proptest-regressions/poll.txt
  out=$("$bin" w79_random_rename_batches_keep_one_document_per_path --test-threads 1 2>&1); rc=$?
  if [ $rc -eq 0 ]; then pass=$((pass+1)); verdict=PASS; else fail=$((fail+1)); verdict=FAIL; fi
  echo "run $i: $verdict rc=$rc $(echo "$out" | grep -E 'minimal failing input|two documents|test result' | head -3 | tr '\n' ' ')" >> "$log"
  echo "$out" | grep -A 12 'minimal failing input' | head -14 >> "$log"
done
rm -f proptest-regressions/poll.txt
echo "TOTAL runs=$N pass=$pass fail=$fail" >> "$log"
