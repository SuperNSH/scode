#!/usr/bin/env bash
# The audit's whole machine run after the guards, one cargo at a time: every probe group on the
# pinned HEAD (w84 first, its search at the default 240 cases) -> the comments listing -> the red
# proofs on every closing merge's first parent.
set -uo pipefail
export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w84-review-app-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH
export CARGO_BUILD_JOBS=3
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-final.txt"
step() { echo "[$(date +%T)] $1" >> "$here/logs/chain-final.txt"; }
step head
"$here/chain-head.sh" >> "$here/logs/chain-final.txt" 2>&1
step "head exit $? -> comments"
python3 "$here/comments-check.py" /home/thragg/cache/w84-review-app-head/crates /home/thragg/nsh/scode/research/probes/w75-fix/logs/comments-w73-diff.txt > "$here/logs/comments-check-head.txt" 2>&1
step "comments exit $? -> red"
"$here/chain-red.sh" >> "$here/logs/chain-final.txt" 2>&1
step "red exit $? -> done"
echo done > "$here/logs/chain-final-done.txt"
