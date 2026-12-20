#!/usr/bin/env bash
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-all.txt"
"$here/chain-red.sh" >> "$here/logs/chain-all.txt" 2>&1
echo "red done $(date +%T)" >> "$here/logs/chain-all.txt"
"$here/chain-head.sh" >> "$here/logs/chain-all.txt" 2>&1
echo "head done $(date +%T)" >> "$here/logs/chain-all.txt"
"$here/tla/chain-tla.sh" >> "$here/logs/chain-all.txt" 2>&1
echo "tla done $(date +%T)" >> "$here/logs/chain-all.txt"
"$here/chain-guards.sh" >> "$here/logs/chain-all.txt" 2>&1
echo "all done $(date +%T)" >> "$here/logs/chain-all.txt"
