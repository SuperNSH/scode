#!/usr/bin/env bash
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-all.txt"
NOBUILD=1 "$here/chain-head.sh" >> "$here/logs/chain-all.txt" 2>&1
echo "head done $(date +%T)" >> "$here/logs/chain-all.txt"
"$here/chain-red.sh" >> "$here/logs/chain-all.txt" 2>&1
echo "red done $(date +%T)" >> "$here/logs/chain-all.txt"
"$here/chain-rest.sh" >> "$here/logs/chain-all.txt" 2>&1
"$here/fuzz.sh" 2>/dev/null
g="$here/cargo-gated.sh"
T=/home/thragg/cache/w76-review-app-target
"$g" fuzz-extended2 "$T/release/w55-fuzz" 20261215 14 34 30
echo "all done $(date +%T)" >> "$here/logs/chain-all.txt"
