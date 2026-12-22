#!/usr/bin/env bash
# The ignored tests of the two crates the audit touches (debug, then scode-app release).
set -uo pipefail
root=${ROOT:-/home/thragg/cache/w84-review-app-head}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w84-review-app-target
cd "$root"
"$g" guards-ignored cargo test --offline -p scode-app -p scode-workspace -- --ignored
"$g" guards-ignored-release cargo test --release --offline -p scode-app --tests -- --ignored
echo done > "$here/logs/guards-ignored-done.txt"
