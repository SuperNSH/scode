#!/usr/bin/env bash
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-red.txt"
# W76-01..08: the closing merge 628cd04's first parent
UNITS=w77 "$here/red-proof.sh" bdd55d9 red w78 w77 w76 w75 w74 w73 >> "$here/logs/chain-red.txt" 2>&1
echo "w77 red done $(date +%T)" >> "$here/logs/chain-red.txt"
# W74-01..08: the closing merge cd1fa8e's first parent (units only: the w78 seam reads
# ProjectState.fs_batch, which 301fd58 predates, so the probe cannot build there)
UNITS=w75 RED_TARGET=$HOME/cache/w78-review-app-red-target-w75 "$here/red-proof.sh" 301fd58 red-w75 >> "$here/logs/chain-red.txt" 2>&1
echo "w75 red done $(date +%T)" >> "$here/logs/chain-red.txt"
# W72-01..18: the closing merge 38fd507's first parent (unit tests only)
UNITS=w73 RED_TARGET=$HOME/cache/w78-review-app-red-target-w73 "$here/red-proof.sh" f1ed6fe red-w73 >> "$here/logs/chain-red.txt" 2>&1
echo "w73 red done $(date +%T)" >> "$here/logs/chain-red.txt"
