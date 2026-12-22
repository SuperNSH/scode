#!/usr/bin/env bash
# Red proofs, third pass: this audit's w86w on the W85 merge's first parent (pre-W85 seam files),
# then the W81 / W79b / W78 probe groups on their merge parents with the W84 reviewer's probe
# (built without the seam's w83 feature, as W84 ran them).
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
w84=/home/thragg/nsh/scode/research/probes/w84-review-app
: > "$here/logs/chain-red3.txt"
step() { echo "[$(date +%T)] $1" >> "$here/logs/chain-red3.txt"; }
SEAMS_84=1 STRIP=groups "$here/red-proof.sh" b34a9b4 red2 w86w >> "$here/logs/chain-red3.txt" 2>&1
step "w86w at the base exit $? -> w81 probes"
SRC=$w84 FEATURES=w71 "$here/red-proof.sh" 79ffb6c red-w81 w80 w79 w78 >> "$here/logs/chain-red3.txt" 2>&1
step "w81 probes exit $? -> w79b probes"
SRC=$w84 FEATURES=w71 STRIP=w82 "$here/red-proof.sh" 3f22b95 red-w79b w80 w79 w78 >> "$here/logs/chain-red3.txt" 2>&1
step "w79b probes exit $? -> w78 probes"
SRC=$w84 FEATURES=w71 STRIP=w80 "$here/red-proof.sh" c9168fb red-w78 w79 w78 >> "$here/logs/chain-red3.txt" 2>&1
step "w78 probes exit $? -> done"
echo done > "$here/logs/chain-red3-done.txt"
