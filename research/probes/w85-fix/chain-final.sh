#!/usr/bin/env bash
# The committed tree's guards: workspace tests twice, clippy, fmt, --ignored (debug app + workspace,
# release app).
set -uo pipefail
root=/home/thragg/nsh/scode-wt-w85-fix
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w85-fix-target
log="$here/logs"
: > "$log/chain-final.txt"
step() { echo "[$(date +%T)] $1" >> "$log/chain-final.txt"; }
cd "$root"
"$g" final-workspace cargo test --workspace --no-fail-fast --offline >> "$log/chain-final.txt" 2>&1
step "workspace exit $? -> clippy"
"$g" final-clippy cargo clippy --workspace --all-targets --offline -- -D warnings >> "$log/chain-final.txt" 2>&1
step "clippy exit $? -> fmt"
"$g" final-fmt cargo fmt --all -- --check >> "$log/chain-final.txt" 2>&1
step "fmt exit $? -> workspace run 2"
"$g" final-workspace2 cargo test --workspace --no-fail-fast --offline >> "$log/chain-final.txt" 2>&1
step "workspace2 exit $? -> ignored"
"$g" final-ignored cargo test --offline -p scode-app -p scode-workspace -- --ignored >> "$log/chain-final.txt" 2>&1
step "ignored exit $? -> ignored release"
"$g" final-ignored-release cargo test --release --offline -p scode-app --tests -- --ignored >> "$log/chain-final.txt" 2>&1
step "ignored release exit $? -> done"
echo done > "$log/chain-final-done.txt"
