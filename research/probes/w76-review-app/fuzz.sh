#!/usr/bin/env bash
set -uo pipefail
root=/home/thragg/nsh/scode
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
T=${CARGO_TARGET_DIR:-/home/thragg/cache/w76-review-app-target}
export TMPDIR=$HOME/cache/tmp
export SCRATCH=$HOME/cache/w76-review-app-fuzz-work
cd "$root"
"$g" fuzz-build cargo build --release --offline --manifest-path research/probes/w76-review-app/fuzz/Cargo.toml || exit 1
"$g" fuzz-canonical "$T/release/w55-fuzz" 20261215 17 34 0
"$g" fuzz-extended "$T/release/w55-fuzz" 20261215 13 34 17
: > "$here/logs/fuzz-extended2.txt"
echo done > "$log/fuzz-done.txt"
