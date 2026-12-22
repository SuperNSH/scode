#!/usr/bin/env bash
set -uo pipefail
root=/home/thragg/nsh/scode-wt-w75-fix
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
T=${CARGO_TARGET_DIR:-/home/thragg/cache/w75-fix-target}
export TMPDIR=$HOME/cache/tmp
export SCRATCH=$HOME/cache/w75-fix-fuzz-work
cd "$root"
"$g" fuzz-build cargo build --release --offline --manifest-path research/probes/w75-fix/fuzz/Cargo.toml || exit 1
"$g" fuzz-canonical "$T/release/w55-fuzz" 20261215 17 34 0
"$g" fuzz-extended "$T/release/w55-fuzz" 20261215 13 34 17
echo done > "$log/fuzz-done.txt"
