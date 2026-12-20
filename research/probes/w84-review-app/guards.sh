#!/usr/bin/env bash
set -uo pipefail
root=${ROOT:-/home/thragg/cache/w84-review-app-head}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w84-review-app-target
cd "$root"
"$g" guards-workspace cargo test --workspace --no-fail-fast --offline
"$g" guards-clippy cargo clippy --workspace --all-targets --offline -- -D warnings
"$g" guards-fmt cargo fmt --all -- --check
echo done > "$here/logs/guards-done.txt"
