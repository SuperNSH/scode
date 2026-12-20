#!/usr/bin/env bash
# The W84 reviewer probe (every group w54..w84, the fix side's copy with the changed expectations)
# on the fix tree: rebuilds the seams from this worktree's crates/scode-app/src, builds the probe
# (--features w71,w83), runs the groups. NOBUILD=1 reuses the binary. Logs logs/probe-<group>.txt.
set -uo pipefail
root=${ROOT:-/home/thragg/nsh/scode-wt-w85-fix}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
T=${CARGO_TARGET_DIR:-/home/thragg/cache/w85-fix-target}
export TMPDIR=$HOME/cache/tmp
export W80_FAKE_SERVER="$here/willrename_slow.py"
export W82_FAKE_SERVER="$here/willrename_slow.py"
cd "$root"
if [ "${NOBUILD:-0}" != "1" ]; then
  "$here/make-seam.sh" "$root" > "$log/seam-main.txt" 2>&1 || { cat "$log/seam-main.txt"; exit 1; }
  "$here/make-watch-seam.sh" "$root" >> "$log/seam-main.txt" 2>&1 || { cat "$log/seam-main.txt"; exit 1; }
  "$g" probe-build cargo build --release --offline --features w71,w83 --manifest-path research/probes/w85-fix/probe/Cargo.toml || exit 1
  cp "$T/release/w55-review-app-probe" "$T/release/w85-fix-probe" || exit 1
fi
for grp in "$@"; do
  : > "$log/probe-$grp.txt"
  "$T/release/w85-fix-probe" "$grp" >> "$log/probe-$grp.txt" 2>&1; echo "exit $?" >> "$log/probe-$grp.txt"
done
echo done > "$log/probe-done.txt"
