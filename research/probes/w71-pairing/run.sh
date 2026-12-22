#!/usr/bin/env bash
# W71 probe driver: rebuilds the seams from the worktree, builds the probe
# (feature w71 = the explicit-follow group), runs every reviewer group and
# the new w71 group; logs to logs/.
set -uo pipefail
root=${1:-/home/thragg/nsh/scode-wt-w71-pairing}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
T=${CARGO_TARGET_DIR:-$HOME/cache/w71-pairing-target}
export TMPDIR=$HOME/cache/tmp
cd "$root"
"$here/make-seam.sh" "$root" > "$log/seam-main.txt" 2>&1
"$here/make-watch-seam.sh" "$root" >> "$log/seam-main.txt" 2>&1
"$g" probe-build cargo build --release --offline --features w71 --manifest-path research/probes/w71-pairing/probe/Cargo.toml || exit 1
: > "$log/probe-main-run1.txt"
"$T/release/w55-review-app-probe" >> "$log/probe-main-run1.txt" 2>&1; echo "exit $?" >> "$log/probe-main-run1.txt"
for grp in w58 w60; do
  : > "$log/probe-$grp.txt"
  "$T/release/w55-review-app-probe" "$grp" >> "$log/probe-$grp.txt" 2>&1; echo "exit $?" >> "$log/probe-$grp.txt"
done
for grp in w62 w62diag w64 w66 w71; do
  : > "$log/probe-$grp.txt"
  "$T/release/w55-review-app-probe" "$grp" >> "$log/probe-$grp.txt" 2>&1; echo "exit $?" >> "$log/probe-$grp.txt"
done
echo done > "$log/probe-done.txt"
