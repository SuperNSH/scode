#!/usr/bin/env bash
# W78-01..02: the closing merge aa128b4's first parent c9168fb (the w79 + w78 groups and the
# w79 units). Then the earlier closures, units only: W76-01..08 at bdd55d9 (= 628cd04^1),
# W74-01..08 at 301fd58 (= cd1fa8e^1), W72-01..18 at f1ed6fe (= 38fd507^1).
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-red.txt"
export CARGO_TARGET_DIR=$HOME/cache/w80-review-target
"$here/red-proof.sh" c9168fb red-w79 w79 w79 w78 >> "$here/logs/chain-red.txt" 2>&1
echo "w79 red done $(date +%T)" >> "$here/logs/chain-red.txt"
UNITS=w77 RED_TARGET=$HOME/cache/w80-review-app-red-target-w77 "$here/red-proof.sh" bdd55d9 red-w77 >> "$here/logs/chain-red.txt" 2>&1
echo "w77 red done $(date +%T)" >> "$here/logs/chain-red.txt"
UNITS=w75 RED_TARGET=$HOME/cache/w80-review-app-red-target-w75 "$here/red-proof.sh" 301fd58 red-w75 >> "$here/logs/chain-red.txt" 2>&1
echo "w75 red done $(date +%T)" >> "$here/logs/chain-red.txt"
UNITS=w73 RED_TARGET=$HOME/cache/w80-review-app-red-target-w73 "$here/red-proof.sh" f1ed6fe red-w73 >> "$here/logs/chain-red.txt" 2>&1
echo "w73 red done $(date +%T)" >> "$here/logs/chain-red.txt"
