#!/usr/bin/env bash
set -uo pipefail
export CARGO_TARGET_DIR=$HOME/cache/w80-review-target
here=$(cd "$(dirname "$0")" && pwd)
"$here/guards.sh"
"$here/proptest-repeat.sh" 20
"$here/fuzz.sh"
