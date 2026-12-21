#!/usr/bin/env bash
# Red proofs on each closing merge's first parent, one cargo at a time. W85 (4a4c7bd^1 = b34a9b4:
# the w84 group with the fix side's expectations — 75 / 21 / 28 there —, the w82 / w80 / w79
# controls, this audit's w86w shape at the base, then the transplanted w85 units), then the waves
# W84 already verified, re-run as the brief asks: W83 (8e166f0^1 = cf12569), W81 (ad1a3f6^1 =
# 79ffb6c), W79b (18be9d9^1 = 3f22b95), W78 (aa128b4^1 = c9168fb), W76 (628cd04^1 = bdd55d9),
# W74 (cd1fa8e^1 = 301fd58), W72 (38fd507^1 = f1ed6fe).
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-red.txt"
step() { echo "[$(date +%T)] $1" >> "$here/logs/chain-red.txt"; }
STRIP=w86 "$here/red-proof.sh" b34a9b4 red w84 w82 w80 w79 w86w >> "$here/logs/chain-red.txt" 2>&1
step "w85 probes exit $? -> w85 units"
UNITS=w85 STRIP=w86 "$here/red-proof.sh" b34a9b4 redu >> "$here/logs/chain-red.txt" 2>&1
step "w85 units exit $? -> w83 probes"
FEATURES=w71 STRIP=w86 "$here/red-proof.sh" cf12569 red-w82 w82 w84 w80 w79 >> "$here/logs/chain-red.txt" 2>&1
step "w83 probes exit $? -> w83 units"
FEATURES=w71 UNITS=w83 STRIP=w86 "$here/red-proof.sh" cf12569 redu-w83 >> "$here/logs/chain-red.txt" 2>&1
step "w83 units exit $? -> w81 probes"
STRIP=w82 "$here/red-proof.sh" 79ffb6c red-w81 w80 w79 w78 >> "$here/logs/chain-red.txt" 2>&1
step "w81 probes exit $? -> w81 units"
UNITS=w81 STRIP=w82 "$here/red-proof.sh" 79ffb6c redu-w81 >> "$here/logs/chain-red.txt" 2>&1
step "w81 units exit $? -> w79b probes"
STRIP=w82 "$here/red-proof.sh" 3f22b95 red-w79b w80 w79 w78 >> "$here/logs/chain-red.txt" 2>&1
step "w79b probes exit $? -> w79b units"
UNITS=w79b STRIP=w82 "$here/red-proof.sh" 3f22b95 redu-w79b >> "$here/logs/chain-red.txt" 2>&1
step "w79b units exit $? -> w78 probes"
STRIP=w80 "$here/red-proof.sh" c9168fb red-w78 w79 w78 >> "$here/logs/chain-red.txt" 2>&1
step "w78 probes exit $? -> w78 units"
UNITS=w79 STRIP=w80 "$here/red-proof.sh" c9168fb redu-w79 >> "$here/logs/chain-red.txt" 2>&1
step "w78 units exit $? -> w76 units"
UNITS=w77 STRIP=w80 "$here/red-proof.sh" bdd55d9 redu-w77 >> "$here/logs/chain-red.txt" 2>&1
step "w76 units exit $? -> w74 units"
UNITS=w75 STRIP=w80 "$here/red-proof.sh" 301fd58 redu-w75 >> "$here/logs/chain-red.txt" 2>&1
step "w74 units exit $? -> w72 units"
UNITS=w73 STRIP=w80 "$here/red-proof.sh" f1ed6fe redu-w73 >> "$here/logs/chain-red.txt" 2>&1
step "w72 units exit $? -> done"
echo done > "$here/logs/chain-red-done.txt"
