#!/usr/bin/env bash
# guards (workspace, clippy, fmt) -> the two deterministic proptests x5 -> fuzz -> --ignored (debug + release) -> TLC -> the comments listing.
set -uo pipefail
export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w86-review-app-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH
export CARGO_BUILD_JOBS=3
here=$(cd "$(dirname "$0")" && pwd)
root=${ROOT:-$HOME/cache/w86-review-app-head}
: > "$here/logs/chain-guards.txt"
step() { echo "[$(date +%T)] $1" >> "$here/logs/chain-guards.txt"; }
step guards
"$here/guards.sh" >> "$here/logs/chain-guards.txt" 2>&1
step "guards exit $? -> proptest x5"
"$here/proptest-repeat.sh" 5 >> "$here/logs/chain-guards.txt" 2>&1
step "proptest exit $? -> fuzz"
"$here/fuzz.sh" >> "$here/logs/chain-guards.txt" 2>&1
step "fuzz exit $? -> ignored"
"$here/guards-ignored.sh" >> "$here/logs/chain-guards.txt" 2>&1
step "ignored exit $? -> tla"
"$here/tla/chain-tla.sh" >> "$here/logs/chain-guards.txt" 2>&1
step "tla exit $? -> comments"
python3 "$here/comments-check.py" "$root/crates" "$root/research/probes/w75-fix/logs/comments-w73-diff.txt" > "$here/logs/comments-check-head.txt" 2>&1
step "comments exit $? -> done"
echo done > "$here/logs/chain-guards-done.txt"
