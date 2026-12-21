#!/usr/bin/env bash
# The fix tree's final `w87_tests` module transplanted into a scratch worktree at the base
# revision (as `w87_transplant`; the app code under test is the base's) and run there in this
# package's target (the registry artifacts are shared; the workspace crates are rebuilt for the
# scratch path). The worktree is removed on exit. Usage: red-units.sh <base-rev> <log-tag>
set -uo pipefail
root=${ROOT:-/home/thragg/nsh/scode-wt-w87-project}
base_rev=${1:?base rev}
tag=${2:?log tag}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
base=$HOME/cache/w87-project-base
export TMPDIR=$HOME/cache/tmp
cd "$root"
: > "$log/$tag-worktree.txt"
rm -rf "$base"
git worktree prune
git worktree add --detach "$base" "$base_rev" >> "$log/$tag-worktree.txt" 2>&1 || exit 1
echo "base=$base_rev ($(git rev-parse "$base_rev")) fix=$(git rev-parse HEAD) crates-dirty=$(git status --porcelain crates | wc -l)" >> "$log/$tag-worktree.txt"
cleanup() {
  git -C "$root" worktree remove --force "$base" >> "$log/$tag-worktree.txt" 2>&1
  git -C "$root" worktree prune
  echo "worktree removed $(date +%T)" >> "$log/$tag-worktree.txt"
}
trap cleanup EXIT
python3 "$here/transplant-w87.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || { cat "$log/$tag-transplant.txt"; exit 1; }
cat "$log/$tag-transplant.txt"
"$g" "$tag-unit-app" cargo test --offline -p scode-app --lib w87_transplant --manifest-path "$base/Cargo.toml"
echo "exit $?" > "$log/$tag-done.txt"
