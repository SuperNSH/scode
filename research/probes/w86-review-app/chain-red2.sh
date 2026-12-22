#!/usr/bin/env bash
# Red proofs, second pass: W85 at 4a4c7bd^1 = b34a9b4 with the W84 reviewer's probe (the w84 group
# as the reviewer wrote it: 75 / 21 / 28 there; controls), the transplanted w85 units + the w46
# shape at the base, this audit's w86w at the base (pre-W85 seam files); then W83, W81, W79b, W78,
# W76, W74, W72 on their merge parents with the W84 reviewer's probe and transplants.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
w84=/home/thragg/nsh/scode/research/probes/w84-review-app
: > "$here/logs/chain-red.txt"
step() { echo "[$(date +%T)] $1" >> "$here/logs/chain-red.txt"; }
SRC=$w84 "$here/red-proof.sh" b34a9b4 red w84 w82 w80 w79 >> "$here/logs/chain-red.txt" 2>&1
step "w85 probes (W84 reviewer's group) exit $? -> w85 units + w46 shape"
UNITS=w85 STRIP=groups "$here/red-proof.sh" b34a9b4 redu >> "$here/logs/chain-red.txt" 2>&1
step "w85 units exit $? -> w86w at the base"
SEAMS_84=1 STRIP=groups "$here/red-proof.sh" b34a9b4 red2 w86w >> "$here/logs/chain-red.txt" 2>&1
step "w86w at the base exit $? -> w83"
SRC=$w84 FEATURES=w71 "$here/red-proof.sh" cf12569 red-w82 w82 w84 w80 w79 >> "$here/logs/chain-red.txt" 2>&1
step "w83 probes exit $? -> w83 units"
SRC=$w84 FEATURES=w71 UNITS=w83 "$here/red-proof.sh" cf12569 redu-w83 >> "$here/logs/chain-red.txt" 2>&1
step "w83 units exit $? -> w81"
SRC=$w84 "$here/red-proof.sh" 79ffb6c red-w81 w80 w79 w78 >> "$here/logs/chain-red.txt" 2>&1
step "w81 probes exit $? -> w81 units"
SRC=$w84 UNITS=w81 STRIP=w82 "$here/red-proof.sh" 79ffb6c redu-w81 >> "$here/logs/chain-red.txt" 2>&1
step "w81 units exit $? -> w79b"
SRC=$w84 STRIP=w82 "$here/red-proof.sh" 3f22b95 red-w79b w80 w79 w78 >> "$here/logs/chain-red.txt" 2>&1
step "w79b probes exit $? -> w79b units"
SRC=$w84 UNITS=w79b STRIP=w82 "$here/red-proof.sh" 3f22b95 redu-w79b >> "$here/logs/chain-red.txt" 2>&1
step "w79b units exit $? -> w78"
SRC=$w84 STRIP=w80 "$here/red-proof.sh" c9168fb red-w78 w79 w78 >> "$here/logs/chain-red.txt" 2>&1
step "w78 probes exit $? -> w78 units"
SRC=$w84 UNITS=w79 STRIP=w80 "$here/red-proof.sh" c9168fb redu-w79 >> "$here/logs/chain-red.txt" 2>&1
step "w78 units exit $? -> w76 units"
SRC=$w84 UNITS=w77 STRIP=w80 "$here/red-proof.sh" bdd55d9 redu-w77 >> "$here/logs/chain-red.txt" 2>&1
step "w76 units exit $? -> w74 units"
SRC=$w84 UNITS=w75 STRIP=w80 "$here/red-proof.sh" 301fd58 redu-w75 >> "$here/logs/chain-red.txt" 2>&1
step "w74 units exit $? -> w72 units"
SRC=$w84 UNITS=w73 STRIP=w80 "$here/red-proof.sh" f1ed6fe redu-w73 >> "$here/logs/chain-red.txt" 2>&1
step "w72 units exit $? -> done"
echo done > "$here/logs/chain-red-done.txt"
