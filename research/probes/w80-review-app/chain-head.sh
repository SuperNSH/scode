#!/usr/bin/env bash
set -uo pipefail
export CARGO_TARGET_DIR=$HOME/cache/w80-review-target
here=$(cd "$(dirname "$0")" && pwd)
"$here/run.sh" w80 w79 w78 w77 w76 w75 w74 w72shapes w72mispair w72follow w72reconcile w72editor w72watcher w72spec w73 w71 w66 w64 w62 w60 w58 w54 readdir missed
