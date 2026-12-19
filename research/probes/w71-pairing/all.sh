#!/usr/bin/env bash
# W71 driver: closure probes, reviewer probe groups, guards (workspace tests,
# clippy, fmt, ignored) — every cargo call goes through cargo-gated.sh.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=${1:-/home/thragg/nsh/scode-wt-w71-pairing}
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w71-pairing-target
cd "$root"
"$here/closure.sh"
"$here/run.sh"
"$here/guards.sh"
echo done > "$here/logs/all-done.txt"
