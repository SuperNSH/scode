#!/usr/bin/env bash
# guards -> every probe group at HEAD -> the red proofs, one cargo at a time.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-all.txt"
"$here/chain-guards.sh" >> "$here/logs/chain-all.txt" 2>&1
echo "guards done $(date +%T)" >> "$here/logs/chain-all.txt"
"$here/chain-head.sh" >> "$here/logs/chain-all.txt" 2>&1
echo "head done $(date +%T)" >> "$here/logs/chain-all.txt"
"$here/chain-red.sh" >> "$here/logs/chain-all.txt" 2>&1
echo "red done $(date +%T)" >> "$here/logs/chain-all.txt"
echo done > "$here/logs/chain-all-done.txt"
