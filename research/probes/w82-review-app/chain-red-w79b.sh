#!/usr/bin/env bash
# The W79b red proof (re-run after the seam strip was taught STRIP=w82): the w80 group at the W79b
# merge's first parent (W80-01 red in its w80a half) and the w79b / w79 units there.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w82-review-app-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH
export CARGO_BUILD_JOBS=3
: > "$here/logs/chain-red-w79b.txt"
step() { echo "[$(date +%T)] $1" >> "$here/logs/chain-red-w79b.txt"; }
step "w79b probes"
STRIP=w82 "$here/red-proof.sh" 3f22b95 red-w79b w80 w79 w78 >> "$here/logs/chain-red-w79b.txt" 2>&1
step "w79b probes exit $? -> w79b units"
STRIP=w82 UNITS=w79b "$here/red-proof.sh" 3f22b95 redu-w79b >> "$here/logs/chain-red-w79b.txt" 2>&1
step "w79b units exit $? -> done"
echo done > "$here/logs/chain-red-w79b-done.txt"
