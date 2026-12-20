#!/usr/bin/env bash
# After chain-final.sh is done (it waits for its done file, so no two probe runs or builds of this
# audit overlap): rebuild the probe from the final sources and run w84, then w82 and w80 again with
# the same binary (their chain-head runs died in the fake language server's 10 s initialize window
# while a cargo build of this agent ran beside them).
set -uo pipefail
export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w84-review-app-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH
export CARGO_BUILD_JOBS=3
here=$(cd "$(dirname "$0")" && pwd)
log="$here/logs/chain-final3.txt"
: > "$log"
while [ ! -f "$here/logs/chain-final-done.txt" ]; do sleep 10; done
cp "$here/logs/probe-w84.txt" "$here/logs/probe-w84-chain-head.txt"
cp "$here/logs/probe-w82.txt" "$here/logs/probe-w82-chain-head-load-flake.txt"
cp "$here/logs/probe-w80.txt" "$here/logs/probe-w80-chain-head-load-flake.txt"
echo "[$(date +%T)] rebuild + w84" >> "$log"
"$here/run.sh" w84 >> "$log" 2>&1
echo "[$(date +%T)] w84 exit $? -> w82 w80" >> "$log"
NOBUILD=1 "$here/run.sh" w82 w80 >> "$log" 2>&1
echo "[$(date +%T)] w82 w80 exit $? -> done" >> "$log"
echo done > "$here/logs/chain-final3-done.txt"
