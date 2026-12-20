#!/usr/bin/env bash
# R-01 / R-02 red at the base 79ffb6c (= feat/root-core HEAD = the fix's start commit): the
# reviewer's w80 group (+ w79, w78 as controls green at the base), then the transplanted units.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-red.txt"
"$here/red-proof.sh" 79ffb6c red w80 w79 w78 >> "$here/logs/chain-red.txt" 2>&1
echo "probe red done $(date +%T)" >> "$here/logs/chain-red.txt"
UNITS=w81 "$here/red-proof.sh" 79ffb6c redu >> "$here/logs/chain-red.txt" 2>&1
echo "units red done $(date +%T)" >> "$here/logs/chain-red.txt"
