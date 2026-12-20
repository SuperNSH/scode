#!/usr/bin/env bash
# The ignored tests of the two crates the audit touches (debug; the known debug-only w69 item fails).
set -uo pipefail
root=${ROOT:-/home/thragg/cache/w82-review-app-head}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
export TMPDIR=$HOME/cache/tmp
cd "$root"
"$g" guards-ignored cargo test --offline -p scode-app -p scode-workspace -- --ignored
echo done > "$here/logs/guards-ignored-done.txt"
