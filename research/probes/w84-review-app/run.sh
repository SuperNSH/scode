#!/usr/bin/env bash
# Rebuilds the seams from ROOT's crates/scode-app/src, syncs the probe there, builds it (feature
# w71), runs the groups. NOBUILD=1 reuses the binary. Logs logs/probe-<group>.txt.
set -uo pipefail
export ROOT=${ROOT:-/home/thragg/cache/w84-review-app-head}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
T=${CARGO_TARGET_DIR:-/home/thragg/cache/w84-review-app-target}
export TMPDIR=$HOME/cache/tmp
export W80_FAKE_SERVER="$ROOT/research/probes/w84-review-app/willrename_slow.py"
export W82_FAKE_SERVER="$ROOT/research/probes/w84-review-app/willrename_slow.py"
cd "$ROOT"
if [ "${NOBUILD:-0}" != "1" ]; then
  "$here/make-seam.sh" "$ROOT" > "$log/seam-main.txt" 2>&1 || { cat "$log/seam-main.txt"; exit 1; }
  "$here/make-watch-seam.sh" "$ROOT" >> "$log/seam-main.txt" 2>&1 || { cat "$log/seam-main.txt"; exit 1; }
  "$here/sync-probe.sh" >> "$log/seam-main.txt" 2>&1 || { cat "$log/seam-main.txt"; exit 1; }
  "$g" probe-build cargo build --release --offline --features w71,w83 --manifest-path "$ROOT/research/probes/w84-review-app/probe/Cargo.toml" || exit 1
  cp "$T/release/w55-review-app-probe" "$T/release/w84-review-app-probe" || exit 1
fi
cd "$ROOT"
for grp in "$@"; do
  : > "$log/probe-$grp.txt"
  "$T/release/w84-review-app-probe" "$grp" >> "$log/probe-$grp.txt" 2>&1; echo "exit $?" >> "$log/probe-$grp.txt"
done
echo done > "$log/probe-done.txt"
