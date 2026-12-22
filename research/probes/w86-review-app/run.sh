#!/usr/bin/env bash
# The W85-fix probe (every group w54..w84, the fix side's copy with the changed expectations) plus
# this audit's w86 group, on the pinned HEAD: syncs the probe into the worktree, rebuilds the seams
# from its crates/scode-app/src, builds the probe (--features w71,w83), runs the groups. NOBUILD=1
# reuses the binary. Logs logs/probe-<group>.txt.
set -uo pipefail
root=${ROOT:-$HOME/cache/w86-review-app-head}
here=$(cd "$(dirname "$0")" && pwd)
dst="$root/research/probes/w86-review-app"
g="$here/cargo-gated.sh"
log="$here/logs"
T=${CARGO_TARGET_DIR:-/home/thragg/cache/w86-review-app-target}
export TMPDIR=$HOME/cache/tmp
export W80_FAKE_SERVER="$dst/willrename_slow.py"
export W82_FAKE_SERVER="$dst/willrename_slow.py"
export W86_FAKE_SERVER="$dst/lsp_record.py"
cd "$root"
"$here/sync-probe.sh" || exit 1
if [ "${NOBUILD:-0}" != "1" ]; then
  "$dst/make-seam.sh" "$root" > "$log/seam-main.txt" 2>&1 || { cat "$log/seam-main.txt"; exit 1; }
  "$dst/make-watch-seam.sh" "$root" >> "$log/seam-main.txt" 2>&1 || { cat "$log/seam-main.txt"; exit 1; }
  "$g" probe-build cargo build --release --offline --features w71,w83 --manifest-path "$dst/probe/Cargo.toml" || exit 1
  cp "$T/release/w55-review-app-probe" "$T/release/w86-review-app-probe" || exit 1
fi
for grp in "$@"; do
  : > "$log/probe-$grp.txt"
  "$T/release/w86-review-app-probe" "$grp" >> "$log/probe-$grp.txt" 2>&1; echo "exit $?" >> "$log/probe-$grp.txt"
done
echo done > "$log/probe-done.txt"
