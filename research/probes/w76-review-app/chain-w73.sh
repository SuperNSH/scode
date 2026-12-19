#!/usr/bin/env bash
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-w73.txt"
"$here/red-units-w73.sh" f1ed6fe red-w73 >> "$here/logs/chain-w73.txt" 2>&1
echo "w73 units done $(date +%T)" >> "$here/logs/chain-w73.txt"
"$here/red-fuzz.sh" 301fd58 14 30 >> "$here/logs/chain-w73.txt" 2>&1
echo "base fuzz done $(date +%T)" >> "$here/logs/chain-w73.txt"
