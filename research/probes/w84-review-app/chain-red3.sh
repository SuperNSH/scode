#!/usr/bin/env bash
# W81's probes at its first parent 79ffb6c (the w80 group + the w79 / w78 controls), the step
# chain-red.sh could not build (the w84 group's no-`w83` branch did not compile there); after
# chain-red2.sh.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-red3.txt"
while [ ! -f "$here/logs/chain-red2-done.txt" ]; do sleep 10; done
"$here/red-proof.sh" 79ffb6c red3-w81 w80 w79 w78 >> "$here/logs/chain-red3.txt" 2>&1
echo "[$(date +%T)] w81 probes exit $?" >> "$here/logs/chain-red3.txt"
echo done > "$here/logs/chain-red3-done.txt"
