#!/usr/bin/env bash
# A debug build of the probe (the workspace tests run in debug): same sources as run.sh builds,
# copied to $CARGO_TARGET_DIR/debug/w86-review-app-probe-debug.
set -uo pipefail
root=${ROOT:-$HOME/cache/w86-review-app-head}
here=$(cd "$(dirname "$0")" && pwd)
dst="$root/research/probes/w86-review-app"
T=${CARGO_TARGET_DIR:-/home/thragg/cache/w86-review-app-target}
export TMPDIR=$HOME/cache/tmp
cd "$root"
"$here/sync-probe.sh" || exit 1
"$dst/make-seam.sh" "$root" > "$here/logs/seam-debug.txt" 2>&1 || { tail -20 "$here/logs/seam-debug.txt"; exit 1; }
"$here/cargo-gated.sh" probe-build-debug cargo build --offline --features w71,w83 --manifest-path "$dst/probe/Cargo.toml" || exit 1
cp "$T/debug/w55-review-app-probe" "$T/debug/w86-review-app-probe-debug" || exit 1
echo done > "$here/logs/probe-build-debug-done.txt"
