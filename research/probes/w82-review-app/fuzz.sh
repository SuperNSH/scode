#!/usr/bin/env bash
# Operation-model fuzz (seed 20261215): canonical 17 trials, extended 13 from trial 17 (>= 120 s), a
# further 14 from trial 30 and 20 from trial 44, as W79b / W80 / W81 ran them.
set -uo pipefail
root=${ROOT:-/home/thragg/cache/w82-review-app-head}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
T=${CARGO_TARGET_DIR:-/home/thragg/cache/w82-review-app-target}
export TMPDIR=$HOME/cache/tmp
export SCRATCH=$HOME/cache/w82-review-app-fuzz-work
"$here/sync-probe.sh" || exit 1
"$g" fuzz-build cargo build --release --offline --manifest-path "$root/research/probes/w82-review-app/fuzz/Cargo.toml" || exit 1
"$g" fuzz-canonical "$T/release/w55-fuzz" 20261215 17 34 0
"$g" fuzz-extended "$T/release/w55-fuzz" 20261215 13 34 17
"$g" fuzz-extended2 "$T/release/w55-fuzz" 20261215 14 34 30
"$g" fuzz-extended3 "$T/release/w55-fuzz" 20261215 20 34 44
echo done > "$log/fuzz-done.txt"
