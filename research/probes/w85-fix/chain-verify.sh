#!/usr/bin/env bash
# The fix tree's guard set: every probe group -> TLC -> workspace, clippy, fmt -> the deterministic
# proptests x5 -> fuzz -> --ignored (debug + release) -> the comments listing -> a second workspace run.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=/home/thragg/nsh/scode-wt-w85-fix
g="$here/cargo-gated.sh"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w85-fix-target
log="$here/logs"
: > "$log/chain-verify.txt"
step() { echo "[$(date +%T)] $1" >> "$log/chain-verify.txt"; }
step "head"
"$here/chain-head.sh" >> "$log/chain-verify.txt" 2>&1
step "head exit $? -> tla"
"$here/tla/chain-tla.sh" >> "$log/chain-verify.txt" 2>&1
step "tla exit $? -> guards"
"$here/guards.sh" >> "$log/chain-verify.txt" 2>&1
step "guards exit $? -> proptests x5"
"$here/proptest-repeat.sh" 5 >> "$log/chain-verify.txt" 2>&1
step "proptests exit $? -> fuzz"
"$here/fuzz.sh" >> "$log/chain-verify.txt" 2>&1
step "fuzz exit $? -> ignored"
"$here/guards-ignored.sh" >> "$log/chain-verify.txt" 2>&1
step "ignored exit $? -> comments"
cd "$root"
python3 "$here/comments-check.py" "$root/crates" research/probes/w75-fix/logs/comments-w73-diff.txt > "$log/comments-check-fix.txt" 2>&1
step "comments exit $? -> workspace run 2"
"$g" guards-workspace2 cargo test --workspace --no-fail-fast --offline >> "$log/chain-verify.txt" 2>&1
step "workspace2 exit $? -> done"
echo done > "$log/chain-verify-done.txt"
