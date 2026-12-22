#!/usr/bin/env bash
# W78 reviewer probe driver: rebuilds the seams from this worktree's HEAD, builds
# the probe (feature w71 = w71..w77 groups + w78), runs the groups; logs to logs/.
set -uo pipefail
root=${ROOT:-/home/thragg/nsh/scode}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
T=${CARGO_TARGET_DIR:-$HOME/cache/w78-review-app-target}
export TMPDIR=$HOME/cache/tmp
cd "$root"
if [ "${NOBUILD:-0}" != "1" ]; then
  "$here/make-seam.sh" "$root" > "$log/seam-main.txt" 2>&1 || exit 1
  "$here/make-watch-seam.sh" "$root" >> "$log/seam-main.txt" 2>&1 || exit 1
  "$g" probe-build cargo build --release --offline --features w71 --manifest-path research/probes/w78-review-app/probe/Cargo.toml || exit 1
  cp "$T/release/w55-review-app-probe" "$T/release/w78-review-app-probe" || exit 1
fi
for grp in "$@"; do
  : > "$log/probe-$grp.txt"
  "$T/release/w78-review-app-probe" "$grp" >> "$log/probe-$grp.txt" 2>&1; echo "exit $?" >> "$log/probe-$grp.txt"
done
echo done > "$log/probe-done.txt"
