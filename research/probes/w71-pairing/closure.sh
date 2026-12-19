#!/usr/bin/env bash
# W53 + W48 closure probes against the W71 tree (seams rebuilt from HEAD by
# their own make-seam.sh); logs to logs/.
set -uo pipefail
root=${1:-/home/thragg/nsh/scode-wt-w71-pairing}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
T=${CARGO_TARGET_DIR:-$HOME/cache/w71-pairing-target}
export TMPDIR=$HOME/cache/tmp
cd "$root"
"$here/closure/w53-review-app/make-seam.sh" "$root" > "$log/closure-w53-seam.txt" 2>&1
"$g" closure-w53-build cargo build --release --offline --manifest-path research/probes/w71-pairing/closure/w53-review-app/probe/Cargo.toml || exit 1
: > "$log/closure-w53-run1.txt"
"$T/release/w53-review-app-probe" >> "$log/closure-w53-run1.txt" 2>&1; echo "exit $?" >> "$log/closure-w53-run1.txt"
"$g" closure-w48-build cargo build --release --offline --manifest-path research/probes/w71-pairing/closure/w48-review-app/probe/Cargo.toml || exit 1
: > "$log/closure-w48-run1.txt"
"$T/release/w48-review-app-probe" >> "$log/closure-w48-run1.txt" 2>&1; echo "exit $?" >> "$log/closure-w48-run1.txt"
"$T/release/w48-review-app-probe" prepfalse-rename > "$log/closure-w48-prepfalse.txt" 2>&1; echo "exit $?" >> "$log/closure-w48-prepfalse.txt"
echo done > "$log/closure-done.txt"
