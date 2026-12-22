#!/usr/bin/env bash
# W72 guards: workspace tests, clippy -D warnings, fmt (each cargo call gated).
set -uo pipefail
root=${1:-/home/thragg/nsh/scode-wt-w73-fix}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
export TMPDIR=$HOME/cache/tmp
cd "$root"
"$g" guards-workspace cargo test --workspace --no-fail-fast --offline
"$g" guards-clippy cargo clippy --workspace --all-targets --offline -- -D warnings
"$g" guards-fmt cargo fmt --all -- --check
echo done > "$here/logs/guards-done.txt"
