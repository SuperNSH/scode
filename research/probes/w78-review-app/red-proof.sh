#!/usr/bin/env bash
# Red proof for W78: the probe groups built against a base tree in a scratch
# worktree under $HOME/cache (removed on exit): the seam = the base's
# crates/scode-app/src + this probe's seam files. UNITS=w77|w75|none transplants
# the closing wave's regression tests into the base and runs them there.
# Own target dir per base rev (RED_TARGET; cargo fingerprint hazard, W75).
set -uo pipefail
root=${ROOT:-/home/thragg/nsh/scode}
base_rev=${1:?base rev}
tag=${2:?log tag}
shift 2
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
base=$HOME/cache/w78-review-app-base
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=${RED_TARGET:-$HOME/cache/w78-review-app-red-target}
T=$CARGO_TARGET_DIR
units=${UNITS:-none}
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
if [ "$#" -gt 0 ]; then
  bp="$base/research/probes/w78-review-app"
  mkdir -p "$bp/seam" "$bp/logs"
  cp -r "$here/probe" "$here/seam-src" "$here/make-seam.sh" "$here/make-watch-seam.sh" "$bp/"
  cp "$here/seam/Cargo.toml" "$here/seam/.gitignore" "$bp/seam/"
  "$bp/make-seam.sh" "$base" > "$log/$tag-seam.txt" 2>&1 || exit 1
  "$bp/make-watch-seam.sh" "$base" >> "$log/$tag-seam.txt" 2>&1 || exit 1
  "$g" "$tag-build" cargo build --release --offline --features w71 --manifest-path "$bp/probe/Cargo.toml" || exit 1
  cp "$T/release/w55-review-app-probe" "$T/release/w78-review-app-$tag-probe" || exit 1
  for grp in "$@"; do
    : > "$log/$tag-$grp.txt"
    "$T/release/w78-review-app-$tag-probe" "$grp" >> "$log/$tag-$grp.txt" 2>&1; echo "exit $?" >> "$log/$tag-$grp.txt"
  done
fi
case "$units" in
  w77)
    python3 "$here/transplant.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
    "$g" "$tag-unit-app" cargo test --offline -p scode-app --lib w77_transplant --manifest-path "$base/Cargo.toml"
    "$g" "$tag-unit-workspace" cargo test --offline -p scode-workspace --lib w77_transplant --manifest-path "$base/Cargo.toml"
    ;;
  w75)
    python3 "$here/transplant-w75.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
    "$g" "$tag-unit-app" cargo test --offline -p scode-app --lib w75_transplant --manifest-path "$base/Cargo.toml"
    "$g" "$tag-unit-workspace" cargo test --offline -p scode-workspace --lib w73_translate_pairs --manifest-path "$base/Cargo.toml"
    ;;
  w73)
    python3 "$here/transplant-w73.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
    "$g" "$tag-unit-app" cargo test --offline -p scode-app --lib w74_transplant --manifest-path "$base/Cargo.toml"
    ;;
  none) ;;
  *) echo "unknown UNITS=$units" >&2; exit 2 ;;
esac
echo done > "$log/$tag-done.txt"
