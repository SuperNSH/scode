#!/usr/bin/env bash
# w82 and w80 at HEAD with the same binary, after chain-red3.sh: run.sh pointed their fake language
# server at a file sync-probe.sh did not copy into the pinned worktree (so the server never
# started); sync-probe.sh now copies it.
set -uo pipefail
export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w84-review-app-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH
export CARGO_BUILD_JOBS=3
here=$(cd "$(dirname "$0")" && pwd)
log="$here/logs/chain-final4.txt"
: > "$log"
while [ ! -f "$here/logs/chain-red3-done.txt" ]; do sleep 10; done
cp "$here/logs/probe-w82.txt" "$here/logs/probe-w82-chain-final3-missing-fake-server.txt"
cp "$here/logs/probe-w80.txt" "$here/logs/probe-w80-chain-final3-missing-fake-server.txt"
"$here/sync-probe.sh" >> "$log" 2>&1
NOBUILD=1 "$here/run.sh" w82 w80 >> "$log" 2>&1
echo "[$(date +%T)] w82 w80 exit $? -> done" >> "$log"
echo done > "$here/logs/chain-final4-done.txt"
