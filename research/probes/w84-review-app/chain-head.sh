#!/usr/bin/env bash
# Every probe group on the pinned HEAD (w84 first): build once, then run.
set -uo pipefail
export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w84-review-app-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH
export CARGO_BUILD_JOBS=3
here=$(cd "$(dirname "$0")" && pwd)
: > "$here/logs/chain-head.txt"
"$here/run.sh" w84 w82 w80 w79 w78 w77 w76 w75 w74 w72shapes w72mispair w72follow w72reconcile w72editor w72watcher w72spec w73 w71 w66 w64 w62 w60 w58 w54 readdir missed >> "$here/logs/chain-head.txt" 2>&1
echo "groups exit $? $(date +%T)" >> "$here/logs/chain-head.txt"
