#!/usr/bin/env bash
set -uo pipefail
root=${ROOT:-/home/thragg/nsh/scode}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
T=${CARGO_TARGET_DIR:-$HOME/cache/w78-review-app-target}
export TMPDIR=$HOME/cache/tmp
export SCRATCH=$HOME/cache/w78-review-app-fuzz-work
cd "$root"
"$g" fuzz-build cargo build --release --offline --manifest-path research/probes/w78-review-app/fuzz/Cargo.toml || exit 1
"$g" fuzz-canonical "$T/release/w55-fuzz" 20261215 17 34 0
"$g" fuzz-extended "$T/release/w55-fuzz" 20261215 13 34 17
"$g" fuzz-extended2 "$T/release/w55-fuzz" 20261215 14 34 30
"$g" fuzz-extended3 "$T/release/w55-fuzz" 20261215 20 34 44
echo done > "$log/fuzz-done.txt"
