#!/usr/bin/env bash
# Closure (brief step 1): the W53 probe (with the W54 expectations) and the W48 probe, copied under
# closure/ and rebuilt against HEAD, each run twice; plus the prepareRename modes. All cargo through
# cargo-gated.sh; logs in $HOME/cache/w55-logs, copied to logs/.
root=/home/thragg/nsh/scode
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log=$HOME/cache/w55-logs
T=$HOME/cache/w55-review-app-target
export TMPDIR=$HOME/cache/tmp
cd "$root"
"$here/closure/w53-review-app/make-seam.sh" > "$log/closure-w53-seam.txt" 2>&1
"$g" closure-w53-build cargo build --release --offline --manifest-path research/probes/w55-review-app/closure/w53-review-app/probe/Cargo.toml || exit 1
for i in 1 2; do
  echo "[$(date +%T)] run $i" >> "$log/closure-w53-run$i.txt"
  "$T/release/w53-review-app-probe" >> "$log/closure-w53-run$i.txt" 2>&1
  echo "[$(date +%T)] exit $?" >> "$log/closure-w53-run$i.txt"
done
"$T/release/w53-review-app-probe" prepfalse-rename > "$log/closure-w53-prepfalse.txt" 2>&1; echo "exit $?" >> "$log/closure-w53-prepfalse.txt"
"$T/release/w53-review-app-probe" prepnull-rename > "$log/closure-w53-prepnull.txt" 2>&1; echo "exit $?" >> "$log/closure-w53-prepnull.txt"
"$g" closure-w48-build cargo build --release --offline --manifest-path research/probes/w55-review-app/closure/w48-review-app/probe/Cargo.toml || exit 1
for i in 1 2; do
  echo "[$(date +%T)] run $i" >> "$log/closure-w48-run$i.txt"
  "$T/release/w48-review-app-probe" >> "$log/closure-w48-run$i.txt" 2>&1
  echo "[$(date +%T)] exit $?" >> "$log/closure-w48-run$i.txt"
done
"$T/release/w48-review-app-probe" prepfalse-rename > "$log/closure-w48-prepfalse.txt" 2>&1; echo "exit $?" >> "$log/closure-w48-prepfalse.txt"
echo done >> "$log/closure-done.txt"
