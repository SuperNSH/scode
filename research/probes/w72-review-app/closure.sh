#!/usr/bin/env bash
# W53 + W48 closure probes against HEAD (seams rebuilt by their own make-seam.sh).
set -uo pipefail
root=${1:-/home/thragg/nsh/scode}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
T=${CARGO_TARGET_DIR:-$HOME/cache/w72-review-app-target}
export TMPDIR=$HOME/cache/tmp
cd "$root"
"$here/closure/w53-review-app/make-seam.sh" "$root" > "$log/closure-w53-seam.txt" 2>&1
"$g" closure-w53-build cargo build --release --offline --manifest-path research/probes/w72-review-app/closure/w53-review-app/probe/Cargo.toml || exit 1
cp "$T/release/w53-review-app-probe" "$T/release/w72-closure-w53-probe"
: > "$log/closure-w53-run1.txt"
"$T/release/w72-closure-w53-probe" >> "$log/closure-w53-run1.txt" 2>&1; echo "exit $?" >> "$log/closure-w53-run1.txt"
"$g" closure-w48-build cargo build --release --offline --manifest-path research/probes/w72-review-app/closure/w48-review-app/probe/Cargo.toml || exit 1
cp "$T/release/w48-review-app-probe" "$T/release/w72-closure-w48-probe"
: > "$log/closure-w48-run1.txt"
"$T/release/w72-closure-w48-probe" >> "$log/closure-w48-run1.txt" 2>&1; echo "exit $?" >> "$log/closure-w48-run1.txt"
"$T/release/w72-closure-w48-probe" prepfalse-rename > "$log/closure-w48-prepfalse.txt" 2>&1; echo "exit $?" >> "$log/closure-w48-prepfalse.txt"
echo done > "$log/closure-done.txt"
