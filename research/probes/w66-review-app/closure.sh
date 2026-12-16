#!/usr/bin/env bash
set -uo pipefail
root=/home/thragg/nsh/scode
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
T=${CARGO_TARGET_DIR:-$HOME/cache/w66-review-app-target}
export TMPDIR=$HOME/cache/tmp
cd "$root"
"$here/make-seam.sh" "$root" > "$log/seam-main.txt" 2>&1
"$here/make-watch-seam.sh" "$root" >> "$log/seam-main.txt" 2>&1
"$g" probe-build cargo build --release --offline --manifest-path research/probes/w66-review-app/probe/Cargo.toml || exit 1
for i in 1; do
  : > "$log/probe-main-run$i.txt"
  echo "[$(date +%T)] run $i" >> "$log/probe-main-run$i.txt"
  "$T/release/w55-review-app-probe" >> "$log/probe-main-run$i.txt" 2>&1
  echo "[$(date +%T)] exit $?" >> "$log/probe-main-run$i.txt"
done
for grp in w58 w60; do
  : > "$log/probe-$grp.txt"
  "$T/release/w55-review-app-probe" "$grp" >> "$log/probe-$grp.txt" 2>&1
  echo "exit $?" >> "$log/probe-$grp.txt"
done
: > "$log/probe-w62.txt"
"$T/release/w55-review-app-probe" w62 >> "$log/probe-w62.txt" 2>&1
echo "exit $?" >> "$log/probe-w62.txt"
: > "$log/probe-w62diag.txt"
"$T/release/w55-review-app-probe" w62diag >> "$log/probe-w62diag.txt" 2>&1
echo "exit $?" >> "$log/probe-w62diag.txt"
: > "$log/probe-w64.txt"
"$T/release/w55-review-app-probe" w64 >> "$log/probe-w64.txt" 2>&1
echo "exit $?" >> "$log/probe-w64.txt"
: > "$log/probe-w66.txt"
"$T/release/w55-review-app-probe" w66 >> "$log/probe-w66.txt" 2>&1
echo "exit $?" >> "$log/probe-w66.txt"
"$here/closure/w53-review-app/make-seam.sh" "$root" > "$log/closure-w53-seam.txt" 2>&1
"$g" closure-w53-build cargo build --release --offline --manifest-path research/probes/w66-review-app/closure/w53-review-app/probe/Cargo.toml || exit 1
for i in 1; do
  : > "$log/closure-w53-run$i.txt"
  "$T/release/w53-review-app-probe" >> "$log/closure-w53-run$i.txt" 2>&1
  echo "exit $?" >> "$log/closure-w53-run$i.txt"
done
"$T/release/w53-review-app-probe" prepfalse-rename > "$log/closure-w53-prepfalse.txt" 2>&1; echo "exit $?" >> "$log/closure-w53-prepfalse.txt"
"$T/release/w53-review-app-probe" prepnull-rename > "$log/closure-w53-prepnull.txt" 2>&1; echo "exit $?" >> "$log/closure-w53-prepnull.txt"
"$g" closure-w48-build cargo build --release --offline --manifest-path research/probes/w66-review-app/closure/w48-review-app/probe/Cargo.toml || exit 1
for i in 1; do
  : > "$log/closure-w48-run$i.txt"
  "$T/release/w48-review-app-probe" >> "$log/closure-w48-run$i.txt" 2>&1
  echo "exit $?" >> "$log/closure-w48-run$i.txt"
done
"$T/release/w48-review-app-probe" prepfalse-rename > "$log/closure-w48-prepfalse.txt" 2>&1; echo "exit $?" >> "$log/closure-w48-prepfalse.txt"
echo done > "$log/closure-done.txt"
