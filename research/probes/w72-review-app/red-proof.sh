#!/usr/bin/env bash
# Red proof on the merge's first parent (d531a34 = cceff9d^1): (1) the legacy
# reviewer probe groups (feature w71 off: the base has no follow_move /
# reconcile_moves / MoveCandidates) built against the base's
# crates/scode-app/src seam and run there; (2) HEAD's transplantable W71
# regression tests appended to the base's poll.rs / watch.rs (transplant.py)
# and run there. The scratch worktree is removed before exit.
set -uo pipefail
root=${1:-/home/thragg/nsh/scode}
base_rev=${2:-$(git -C "$root" rev-parse cceff9d^1)}
here=$(cd "$(dirname "$0")" && pwd)
base=$HOME/cache/w72-review-app-base
g="$here/cargo-gated.sh"
log="$here/logs"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$HOME/cache/w72-review-app-target}
T=$CARGO_TARGET_DIR
cd "$root"
rm -rf "$base"
git worktree prune
git worktree add --detach "$base" "$base_rev" > "$log/red-worktree.txt" 2>&1 || exit 1
echo "base=$base_rev ($(git -C "$root" log -1 --format=%s "$base_rev"))" >> "$log/red-worktree.txt"
mkdir -p "$base/research/probes/w72-review-app/seam"
cp -r "$here/probe" "$here/seam-src" "$here/make-seam.sh" "$here/make-watch-seam.sh" "$base/research/probes/w72-review-app/"
cp "$here/seam/Cargo.toml" "$here/seam/.gitignore" "$base/research/probes/w72-review-app/seam/"
bp="$base/research/probes/w72-review-app"
sed -i 's/crate::poll::process_fs_event(&mut state, project, kind, path, old, &mut out);/crate::poll::process_fs_event(\&mut state, project, kind, path, old, None, \&mut out);/' "$bp/seam-src/w55_seam.rs"
grep -n "process_fs_event" "$bp/seam-src/w55_seam.rs" >> "$log/red-worktree.txt"
"$bp/make-seam.sh" "$base" > "$log/red-seam.txt" 2>&1
"$bp/make-watch-seam.sh" "$base" >> "$log/red-seam.txt" 2>&1
"$g" red-build cargo build --release --offline --manifest-path "$bp/probe/Cargo.toml" || { git worktree remove --force "$base"; exit 1; }
cp "$T/release/w55-review-app-probe" "$T/release/w72-red-probe"
: > "$log/red-main.txt"
"$T/release/w72-red-probe" >> "$log/red-main.txt" 2>&1; echo "exit $?" >> "$log/red-main.txt"
for grp in w58 w60 w62 w64 w66; do
  : > "$log/red-$grp.txt"
  "$T/release/w72-red-probe" "$grp" >> "$log/red-$grp.txt" 2>&1; echo "exit $?" >> "$log/red-$grp.txt"
done
python3 "$here/transplant.py" "$root" "$base" >> "$log/red-worktree.txt" 2>&1
"$g" red-unit-app cargo test --offline -p scode-app --lib w72_transplant
"$g" red-unit-workspace cargo test --offline -p scode-workspace --lib w72_transplant
git worktree remove --force "$base" >> "$log/red-worktree.txt" 2>&1
git worktree prune
echo done > "$log/red-done.txt"
