#!/usr/bin/env bash
# The two red-proof steps chain-red.sh could not finish, re-run after chain-final3.sh (so no probe
# run or build of this audit overlaps): W83's probes at cf12569 (the w84 group now compiles without
# the seam's `w83` feature) and W79b's at 3f22b95 with STRIP=w82 (that base has no
# FsBatch::blocked_cycle: the w84 + w82 groups are dropped, the w80 group stays).
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-red2.txt"
step() { echo "[$(date +%T)] $1" >> "$here/logs/chain-red2.txt"; }
while [ ! -f "$here/logs/chain-final3-done.txt" ]; do sleep 10; done
"$here/red-proof.sh" cf12569 red2-w82 w82 w84 w80 w79 >> "$here/logs/chain-red2.txt" 2>&1
step "w83 probes exit $? -> w79b probes"
STRIP=w82 "$here/red-proof.sh" 3f22b95 red2-w79b w80 w79 w78 >> "$here/logs/chain-red2.txt" 2>&1
step "w79b probes exit $? -> w71 again at HEAD"
ROOT=/home/thragg/cache/w84-review-app-head NOBUILD=1 "$here/run.sh" w71 >> "$here/logs/chain-red2.txt" 2>&1
step "w71 exit $? -> done"
echo done > "$here/logs/chain-red2-done.txt"
