#!/usr/bin/env bash
# Operation-model fuzz (brief "Guards"): the W51/W52/W54 harness repointed at HEAD, release, seed
# 20261215; canonical trials 0-16 and extended trials 17-29 (>= 120 s). Work dir under $HOME/cache.
root=/home/thragg/nsh/scode
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log=$HOME/cache/w55-logs
T=$HOME/cache/w55-review-app-target
export TMPDIR=$HOME/cache/tmp
export SCRATCH=$HOME/cache/w55-review-app-fuzz-work
cd "$root"
"$g" fuzz-build cargo build --release --offline --manifest-path research/probes/w55-review-app/fuzz/Cargo.toml || exit 1
"$g" fuzz-canonical "$T/release/w55-fuzz" 20261215 17 34 0
"$g" fuzz-extended "$T/release/w55-fuzz" 20261215 13 34 17
echo done >> "$log/fuzz-done.txt"
