#!/usr/bin/env bash
# Red proof: the W71 probe (legacy groups only, feature `w71` off because the
# base has no follow_move/reconcile_moves/MoveCandidates) is built against a
# scratch worktree at the base commit and every group is run there; the
# flipped expectations must FAIL on the base and PASS on the W71 tree.
set -uo pipefail
root=${1:-/home/thragg/nsh/scode-wt-w71-pairing}
base_rev=${2:-$(git -C "$root" rev-parse HEAD)}
here=$(cd "$(dirname "$0")" && pwd)
base=$HOME/cache/w71-red-base
g="$here/cargo-gated.sh"
log="$here/logs"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w71-red-target
cd "$root"
rm -rf "$base"
git worktree prune
git worktree add --detach "$base" "$base_rev" > "$log/red-worktree.txt" 2>&1 || exit 1
echo "base=$base_rev" >> "$log/red-worktree.txt"
mkdir -p "$base/research/probes/w71-pairing/seam"
cp -r "$here/probe" "$here/seam-src" "$here/make-seam.sh" "$here/make-watch-seam.sh" "$base/research/probes/w71-pairing/"
cp "$here/seam/Cargo.toml" "$here/seam/.gitignore" "$base/research/probes/w71-pairing/seam/"
bp="$base/research/probes/w71-pairing"
# the base's process_fs_event still takes the W52 batch id: the base-only seam passes None
sed -i 's/crate::poll::process_fs_event(&mut state, project, kind, path, old, &mut out);/crate::poll::process_fs_event(\&mut state, project, kind, path, old, None, \&mut out);/' "$bp/seam-src/w55_seam.rs"
grep -n "process_fs_event" "$bp/seam-src/w55_seam.rs" >> "$log/red-worktree.txt"
"$bp/make-seam.sh" "$base" > "$log/red-seam.txt" 2>&1
"$bp/make-watch-seam.sh" "$base" >> "$log/red-seam.txt" 2>&1
diff -rq "$root/crates/scode-app/src" "$here/seam/src" > "$log/red-seam-untouched.txt" 2>&1 || true
"$g" red-build cargo build --release --offline --manifest-path "$base/research/probes/w71-pairing/probe/Cargo.toml" || exit 1
: > "$log/red-main.txt"
"$CARGO_TARGET_DIR/release/w55-review-app-probe" >> "$log/red-main.txt" 2>&1; echo "exit $?" >> "$log/red-main.txt"
for grp in w58 w60 w62 w64 w66; do
  : > "$log/red-$grp.txt"
  "$CARGO_TARGET_DIR/release/w55-review-app-probe" "$grp" >> "$log/red-$grp.txt" 2>&1; echo "exit $?" >> "$log/red-$grp.txt"
done
git worktree remove --force "$base" >> "$log/red-worktree.txt" 2>&1
echo done > "$log/red-done.txt"
