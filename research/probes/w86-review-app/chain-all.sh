#!/usr/bin/env bash
# Every probe group on the pinned HEAD -> the guard set -> the red proofs, one cargo at a time.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-all.txt"
step() { echo "[$(date +%T)] $1" >> "$here/logs/chain-all.txt"; }
step "groups at HEAD"
"$here/chain-head.sh" >> "$here/logs/chain-all.txt" 2>&1
step "groups exit $? -> guards"
"$here/chain-guards.sh" >> "$here/logs/chain-all.txt" 2>&1
step "guards exit $? -> red proofs"
"$here/chain-red.sh" >> "$here/logs/chain-all.txt" 2>&1
step "red proofs exit $? -> done"
echo done > "$here/logs/chain-all-done.txt"
