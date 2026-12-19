#!/usr/bin/env bash
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-rest.txt"
"$here/guards.sh" >> "$here/logs/chain-rest.txt" 2>&1
echo "guards done $(date +%T)" >> "$here/logs/chain-rest.txt"
"$here/fuzz.sh" >> "$here/logs/chain-rest.txt" 2>&1
echo "fuzz done $(date +%T)" >> "$here/logs/chain-rest.txt"
"$here/red-fuzz.sh" bdd55d9 14 30 >> "$here/logs/chain-rest.txt" 2>&1
echo "red fuzz done $(date +%T)" >> "$here/logs/chain-rest.txt"
