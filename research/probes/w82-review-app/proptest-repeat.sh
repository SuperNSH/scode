#!/usr/bin/env bash
# Runs the W79b deterministic one-document-per-path proptest N times (the persisted regression file
# is compared, never rewritten), from the pinned HEAD worktree's scode-app crate directory so
# nothing lands in the main checkout.
set -uo pipefail
N=${1:-5}
root=${ROOT:-/home/thragg/cache/w82-review-app-head}
here=$(cd "$(dirname "$0")" && pwd)
T=${CARGO_TARGET_DIR:-/home/thragg/cache/w82-review-app-target}
export TMPDIR=$HOME/cache/tmp
log="$here/logs/proptest-repeat.txt"
: > "$log"
# cargo 1.100 links the test executables under <target>/debug/build/<pkg>/<hash>/out/ (older layouts: debug/deps)
bin=$(ls -t "$T"/debug/build/scode-app/*/out/scode_app-* "$T"/debug/deps/scode_app-* 2>/dev/null | while read -r f; do [ -x "$f" ] && [ "${f##*.}" != "d" ] && echo "$f" && break; done)
[ -n "$bin" ] || { echo "no scode-app lib test binary under $T" >> "$log"; exit 2; }
echo "binary=$bin ($(stat -c %y "$bin"))" >> "$log"
export CARGO_MANIFEST_DIR="$root/crates/scode-app"
cd "$root/crates/scode-app"
before=$(sha256sum proptest-regressions/poll.txt | cut -c1-16)
echo "pinned file sha256[0..16]=$before lines=$(wc -l < proptest-regressions/poll.txt)" >> "$log"
pass=0; fail=0
for i in $(seq 1 "$N"); do
  started=$(date +%s)
  out=$("$bin" w79_random_rename_batches_keep_one_document_per_path --test-threads 1 2>&1); rc=$?
  took=$(( $(date +%s) - started ))
  if [ $rc -eq 0 ]; then pass=$((pass+1)); verdict=PASS; else fail=$((fail+1)); verdict=FAIL; fi
  echo "run $i: $verdict rc=$rc took=${took}s $(echo "$out" | grep -E 'minimal failing input|two documents|test result' | head -3 | tr '\n' ' ')" >> "$log"
  echo "$out" | grep -A 12 'minimal failing input' | head -14 >> "$log"
done
after=$(sha256sum proptest-regressions/poll.txt | cut -c1-16)
echo "pinned file after sha256[0..16]=$after lines=$(wc -l < proptest-regressions/poll.txt)" >> "$log"
echo "TOTAL runs=$N pass=$pass fail=$fail" >> "$log"
