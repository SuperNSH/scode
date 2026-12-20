#!/usr/bin/env bash
# Red proofs on each closing merge's first parent, one cargo at a time: W83 (8e166f0^1 = cf12569:
# the reviewer's w82 group as it stands at HEAD — 139 / 4 / 12 expected there — and the w84 group
# in the same build, then the transplanted w83 units), W81 (ad1a3f6^1 = 79ffb6c: the w80 group +
# the w81 units), W79b (18be9d9^1 = 3f22b95, crates = aa128b4: the w80 group + the w79b / w79
# units), W78 (aa128b4^1 = c9168fb: the w79 + w78 groups + the w79 units), then units only: W76
# (628cd04^1 = bdd55d9), W74 (cd1fa8e^1 = 301fd58), W72 (38fd507^1 = f1ed6fe).
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-red.txt"
step() { echo "[$(date +%T)] $1" >> "$here/logs/chain-red.txt"; }
"$here/red-proof.sh" cf12569 red-w82 w82 w84 w80 w79 >> "$here/logs/chain-red.txt" 2>&1
step "w83 probes (w82 + w84 + controls) exit $? -> w83 units"
UNITS=w83 "$here/red-proof.sh" cf12569 redu-w83 >> "$here/logs/chain-red.txt" 2>&1
step "w83 units exit $? -> w81 probes"
"$here/red-proof.sh" 79ffb6c red-w81 w80 w79 w78 >> "$here/logs/chain-red.txt" 2>&1
step "w81 probes exit $? -> w81 units"
UNITS=w81 "$here/red-proof.sh" 79ffb6c redu-w81 >> "$here/logs/chain-red.txt" 2>&1
step "w81 units exit $? -> w79b probes"
"$here/red-proof.sh" 3f22b95 red-w79b w80 w79 w78 >> "$here/logs/chain-red.txt" 2>&1
step "w79b probes exit $? -> w79b units"
UNITS=w79b "$here/red-proof.sh" 3f22b95 redu-w79b >> "$here/logs/chain-red.txt" 2>&1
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
