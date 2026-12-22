#!/usr/bin/env bash
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
root=/home/thragg/nsh/scode-wt-w79b-fix
export TMPDIR=$HOME/cache/tmp
log="$here/logs"
: > "$log/chain-verify.txt"
step() { echo "[$(date +%T)] $1" >> "$log/chain-verify.txt"; }
step "head"
"$here/chain-head.sh" >> "$log/chain-verify.txt" 2>&1
step "head exit $? -> tla"
"$here/tla/chain-tla.sh" >> "$log/chain-verify.txt" 2>&1
step "tla exit $? -> guards"
"$here/guards.sh" >> "$log/chain-verify.txt" 2>&1
step "guards exit $? -> workspace run 2"
cd "$root"
"$g" guards-workspace2 cargo test --workspace --no-fail-fast --offline >> "$log/chain-verify.txt" 2>&1
step "workspace2 exit $? -> ignored"
"$here/guards-ignored.sh" >> "$log/chain-verify.txt" 2>&1
step "ignored exit $? -> fuzz"
"$here/fuzz.sh" >> "$log/chain-verify.txt" 2>&1
step "fuzz exit $? -> twenty"
"$here/twenty.sh" >> "$log/chain-verify.txt" 2>&1
step "twenty exit $? -> comments"
python3 "$here/comments-check.py" "$root/crates" research/probes/w75-fix/logs/comments-w73-diff.txt > "$log/comments-check-fix.txt" 2>&1
step "comments exit $? -> done"
echo done > "$log/chain-verify-done.txt"
