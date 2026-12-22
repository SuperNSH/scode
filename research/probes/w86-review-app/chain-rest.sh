#!/usr/bin/env bash
# The rest of the chain after the groups at HEAD: the guard set, then the red proofs, one cargo at a time.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-rest.txt"
step() { echo "[$(date +%T)] $1" >> "$here/logs/chain-rest.txt"; }
step "guards"
"$here/chain-guards.sh" >> "$here/logs/chain-rest.txt" 2>&1
step "guards exit $? -> red proofs"
"$here/chain-red.sh" >> "$here/logs/chain-rest.txt" 2>&1
step "red proofs exit $? -> done"
echo done > "$here/logs/chain-rest-done.txt"
