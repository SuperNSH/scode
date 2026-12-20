#!/usr/bin/env bash
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-all.txt"
"$here/chain-red.sh" >> "$here/logs/chain-all.txt" 2>&1
echo "red done $(date +%T)" >> "$here/logs/chain-all.txt"
"$here/chain-verify.sh" >> "$here/logs/chain-all.txt" 2>&1
echo "all done $(date +%T)" >> "$here/logs/chain-all.txt"
