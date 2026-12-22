#!/usr/bin/env bash
set -uo pipefail
root=${ROOT:-/home/thragg/nsh/scode}
base_rev=${1:-f1ed6fe}
tag=${2:-red-w73}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
base=$HOME/cache/w76-review-app-base-w73
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w76-review-app-red-target-w73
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
python3 "$here/transplant-w73.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
"$g" "$tag-unit-app" cargo test --offline -p scode-app --lib w74_transplant --manifest-path "$base/Cargo.toml"
echo done > "$log/$tag-done.txt"
