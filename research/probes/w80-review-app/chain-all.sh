#!/usr/bin/env bash
set -uo pipefail
export CARGO_TARGET_DIR=$HOME/cache/w80-review-target
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-all.txt"
"$here/chain-red.sh" >> "$here/logs/chain-all.txt" 2>&1
echo "red done $(date +%T)" >> "$here/logs/chain-all.txt"
"$here/guards.sh" >> "$here/logs/chain-all.txt" 2>&1
echo "guards done $(date +%T)" >> "$here/logs/chain-all.txt"
"$here/proptest-repeat.sh" 20 >> "$here/logs/chain-all.txt" 2>&1
echo "proptest done $(date +%T)" >> "$here/logs/chain-all.txt"
"$here/fuzz.sh" >> "$here/logs/chain-all.txt" 2>&1
echo "fuzz done $(date +%T)" >> "$here/logs/chain-all.txt"
