#!/usr/bin/env bash
set -uo pipefail
root=${ROOT:-/home/thragg/nsh/scode-wt-w83-fix}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w83-fix-target
cd "$root"
"$g" guards-ignored cargo test --offline -p scode-app -p scode-workspace -- --ignored
"$g" guards-ignored-release cargo test --release --offline -p scode-app --tests -- --ignored
echo done > "$here/logs/guards-ignored-done.txt"
