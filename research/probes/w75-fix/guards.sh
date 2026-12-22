#!/usr/bin/env bash
# W75 guards: workspace tests, clippy -D warnings, fmt, the touched crates' --ignored
# tests (debug) and scode-app's release --ignored (each cargo call gated, one at a time).
set -uo pipefail
root=${1:-/home/thragg/nsh/scode-wt-w75-fix}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
export TMPDIR=$HOME/cache/tmp
cd "$root"
"$g" guards-workspace cargo test --workspace --no-fail-fast --offline
"$g" guards-clippy cargo clippy --workspace --all-targets --offline -- -D warnings
"$g" guards-fmt cargo fmt --all -- --check
"$g" guards-ignored cargo test --offline -p scode-app -p scode-workspace --tests -- --ignored
"$g" guards-ignored-release cargo test --offline --release -p scode-app --tests -- --ignored
echo done > "$here/logs/guards-done.txt"
