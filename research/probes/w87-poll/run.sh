#!/usr/bin/env bash
set -uo pipefail
root=${ROOT:-/home/thragg/nsh/scode-wt-w87-poll}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
T=${CARGO_TARGET_DIR:-/home/thragg/cache/w87-poll-target}
export TMPDIR=$HOME/cache/tmp
export W80_FAKE_SERVER="$here/willrename_slow.py"
export W82_FAKE_SERVER="$here/willrename_slow.py"
export W86_FAKE_SERVER="$here/lsp_record.py"
cd "$root"
if [ "${NOBUILD:-0}" != "1" ]; then
  "$here/make-seam.sh" "$root" > "$log/seam-main.txt" 2>&1 || { cat "$log/seam-main.txt"; exit 1; }
  "$here/make-watch-seam.sh" "$root" >> "$log/seam-main.txt" 2>&1 || { cat "$log/seam-main.txt"; exit 1; }
  "$g" probe-build cargo build --release --offline --features w71,w83 --manifest-path "$here/probe/Cargo.toml" || exit 1
  cp "$T/release/w55-review-app-probe" "$T/release/w87-poll-probe" || exit 1
fi
for grp in "$@"; do
  tag="$grp${TAG:+-$TAG}"
  : > "$log/probe-$tag.txt"
  "$T/release/w87-poll-probe" "$grp" >> "$log/probe-$tag.txt" 2>&1; echo "exit $?" >> "$log/probe-$tag.txt"
done
echo done > "$log/probe-done.txt"
