#!/usr/bin/env bash
# Red proof: the fix tree's unit tests (poll.rs w79_tests + w79b_tests) transplanted
# into the pre-fix tree (HEAD before the fix) in a scratch worktree under $HOME/cache
# and run there, with the pinned proptest regression file copied next to them. Its own
# target dir (cargo fingerprint hazard, W75). Logs logs/red-*.txt; the worktree is
# removed before exit.
set -uo pipefail
root=${ROOT:-/home/thragg/nsh/scode-wt-w79b-fix}
base_rev=${1:-aa128b4}
tag=${2:-red}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
base=$HOME/cache/w79b-fix-base
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=${RED_TARGET:-$HOME/cache/w79b-fix-red-target}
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
mkdir -p "$base/crates/scode-app/proptest-regressions"
cp "$root/crates/scode-app/proptest-regressions/poll.txt" "$base/crates/scode-app/proptest-regressions/poll.txt"
python3 "$here/transplant.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
for module in w79_transplant w79b_transplant; do
  "$g" "$tag-unit-$module" cargo test --offline -p scode-app --lib "$module" --manifest-path "$base/Cargo.toml"
done
echo done > "$log/$tag-done.txt"
