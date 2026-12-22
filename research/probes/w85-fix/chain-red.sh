#!/usr/bin/env bash
# Red at the base b34a9b4 (= feat/root-core HEAD = the fix's start commit, the code of the W83 merge
# = the audited tree): the reviewer's w84 group as the reviewer wrote it, run from the reviewer's own
# probe directory (research/probes/w84-review-app, byte-identical to this copy before the fix side's
# expectation changes), then the transplanted units.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-red.txt"
RED_TARGET=$HOME/cache/w85-fix-target PROBE=/home/thragg/nsh/scode-wt-w85-fix/research/probes/w84-review-app "$here/red-proof.sh" b34a9b4 red w84 >> "$here/logs/chain-red.txt" 2>&1
echo "probe red done $(date +%T)" >> "$here/logs/chain-red.txt"
UNITS=w85 "$here/red-proof.sh" b34a9b4 redu >> "$here/logs/chain-red.txt" 2>&1
echo "units red done $(date +%T)" >> "$here/logs/chain-red.txt"
