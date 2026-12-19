#!/usr/bin/env bash
# W72 probe driver: rebuilds the seams from HEAD, builds the probe (feature w71
# = w71 + w72 groups), runs every reviewer group; logs to logs/.
set -uo pipefail
root=/home/thragg/nsh/scode
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
T=${CARGO_TARGET_DIR:-$HOME/cache/w72-review-app-target}
export TMPDIR=$HOME/cache/tmp
cd "$root"
"$here/make-seam.sh" "$root" > "$log/seam-main.txt" 2>&1
"$here/make-watch-seam.sh" "$root" >> "$log/seam-main.txt" 2>&1
"$g" probe-build cargo build --release --offline --features w71 --manifest-path research/probes/w72-review-app/probe/Cargo.toml || exit 1
cp "$T/release/w55-review-app-probe" "$T/release/w72-head-probe"
for grp in "$@"; do
  : > "$log/probe-$grp.txt"
  "$T/release/w72-head-probe" "$grp" >> "$log/probe-$grp.txt" 2>&1; echo "exit $?" >> "$log/probe-$grp.txt"
done
echo done > "$log/probe-done.txt"
