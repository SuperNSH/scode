#!/usr/bin/env bash
set -uo pipefail
root=${ROOT:-/home/thragg/nsh/scode}
base_rev=${1:?base rev}
tag=${2:?log tag}
shift 2
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
base=$HOME/cache/w76-review-app-base
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=${RED_TARGET:-$HOME/cache/w76-review-app-red-target}
T=$CARGO_TARGET_DIR
cd "$root"
rm -rf "$base"
git worktree prune
: > "$log/$tag-worktree.txt"
git worktree add --detach "$base" "$base_rev" >> "$log/$tag-worktree.txt" 2>&1 || exit 1
echo "base=$base_rev ($(git rev-parse "$base_rev")) ($(git log -1 --format=%s "$base_rev"))" >> "$log/$tag-worktree.txt"
cleanup() {
  git -C "$root" worktree remove --force "$base" >> "$log/$tag-worktree.txt" 2>&1
  git -C "$root" worktree prune
  echo "worktree removed" >> "$log/$tag-worktree.txt"
}
trap cleanup EXIT
bp="$base/research/probes/w76-review-app"
mkdir -p "$bp/seam" "$bp/logs"
cp -r "$here/probe" "$bp/probe"
cp -r "$here/seam-src" "$bp/seam-src"
cp "$here/make-seam.sh" "$here/make-watch-seam.sh" "$here/transplant.py" "$bp/"
cp "$here/seam/Cargo.toml" "$bp/seam/"
"$bp/make-seam.sh" "$base" > "$log/$tag-seam.txt" 2>&1 || exit 1
"$bp/make-watch-seam.sh" "$base" >> "$log/$tag-seam.txt" 2>&1 || exit 1
"$g" "$tag-build" cargo build --release --offline --features w71 --manifest-path "$bp/probe/Cargo.toml" || exit 1
cp "$T/release/w55-review-app-probe" "$T/release/w76-review-app-$tag-probe" || exit 1
for grp in "$@"; do
  : > "$log/$tag-$grp.txt"
  "$T/release/w76-review-app-$tag-probe" "$grp" >> "$log/$tag-$grp.txt" 2>&1; echo "exit $?" >> "$log/$tag-$grp.txt"
done
if [ "${UNITS:-0}" = "1" ]; then
  python3 "$here/transplant.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
  "$g" "$tag-unit-app" cargo test --offline -p scode-app --lib w75_transplant --manifest-path "$base/Cargo.toml"
  "$g" "$tag-unit-workspace" cargo test --offline -p scode-workspace --lib w73_translate_pairs --manifest-path "$base/Cargo.toml"
fi
echo done > "$log/$tag-done.txt"
