#!/usr/bin/env bash
# The W86 reviewer's probe (research/probes/w86-review-app, byte-identical) on this worktree's
# crates: the seam is rebuilt from crates/scode-app/src inside the reviewer's own directory (its
# seam/src is gitignored there; make-watch-seam.sh regenerates probe/src/watch_seam.rs from the
# unchanged crates/scode-workspace/src/watch.rs), the probe is built (--features w71,w83) in this
# package's target and the groups run. TAG names the logs (probe-<tag>-<group>.txt);
# W86_SECTIONS selects the w86 sections (the reviewer's own switch). NOBUILD=1 reuses the binary
# built under BIN_TAG (default TAG).
set -uo pipefail
root=${ROOT:-/home/thragg/nsh/scode-wt-w87-project}
here=$(cd "$(dirname "$0")" && pwd)
dst="$root/research/probes/w86-review-app"
g="$here/cargo-gated.sh"
log="$here/logs"
T=${CARGO_TARGET_DIR:-/home/thragg/cache/w87-project-target}
tag=${TAG:?TAG}
export TMPDIR=$HOME/cache/tmp
mkdir -p "$log"
cd "$root"
if [ "${NOBUILD:-0}" != "1" ]; then
  "$dst/make-seam.sh" "$root" > "$log/seam-$tag.txt" 2>&1 || { cat "$log/seam-$tag.txt"; exit 1; }
  "$dst/make-watch-seam.sh" "$root" >> "$log/seam-$tag.txt" 2>&1 || { cat "$log/seam-$tag.txt"; exit 1; }
  "$g" "probe-build-$tag" cargo build --release --offline --features w71,w83 --manifest-path "$dst/probe/Cargo.toml" || exit 1
  cp "$T/release/w55-review-app-probe" "$T/release/w87-project-probe-$tag" || exit 1
fi
bin="$T/release/w87-project-probe-${BIN_TAG:-$tag}"
[ -x "$bin" ] || { echo "no probe binary $bin"; exit 1; }
export W80_FAKE_SERVER="$dst/willrename_slow.py"
export W82_FAKE_SERVER="$dst/willrename_slow.py"
export W86_FAKE_SERVER="$dst/lsp_record.py"
for grp in "$@"; do
  : > "$log/probe-$tag-$grp.txt"
  "$bin" "$grp" >> "$log/probe-$tag-$grp.txt" 2>&1
  echo "exit $?" >> "$log/probe-$tag-$grp.txt"
done
echo "done $(date +%T) groups=$* sections=${W86_SECTIONS:-all} head=$(git rev-parse --short HEAD) dirty=$(git status --porcelain crates | wc -l)" > "$log/probe-$tag-done.txt"
