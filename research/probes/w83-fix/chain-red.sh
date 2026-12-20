#!/usr/bin/env bash
# R-01 / R-02 red at the base cf12569 (= feat/root-core HEAD = the fix's start commit, the code of
# the W81 merge): the reviewer's w82 group as the reviewer wrote it (+ w80, w79 as controls), the
# same group with the fix side's one corrected conjunct (red2), then the transplanted units.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-red.txt"
"$here/red-proof.sh" cf12569 red w82 w80 w79 >> "$here/logs/chain-red.txt" 2>&1
echo "probe red done $(date +%T)" >> "$here/logs/chain-red.txt"
RED_TARGET=$HOME/cache/w83-fix-target "$here/red-proof.sh" cf12569 red2 w82 >> "$here/logs/chain-red.txt" 2>&1
echo "probe red2 done $(date +%T)" >> "$here/logs/chain-red.txt"
UNITS=w83 "$here/red-proof.sh" cf12569 redu >> "$here/logs/chain-red.txt" 2>&1
echo "units red done $(date +%T)" >> "$here/logs/chain-red.txt"
