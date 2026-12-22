#!/usr/bin/env bash
# Red proof: the reviewer's w76 group + the W77 group built against the pre-fix tree
# (HEAD before the fix) in a scratch worktree under $HOME/cache; the seam from the
# base's crates/scode-app/src plus this probe's seam files (no transform: the base is
# the fix's start commit). Then the new unit tests (poll.rs w77_tests, save.rs
# w77_tests) transplanted into the base and run there. Logs logs/red-*.txt; the
# worktree is removed before exit. Its own target dir (cargo fingerprint hazard, W75).
set -uo pipefail
root=${ROOT:-/home/thragg/nsh/scode-wt-w77-fix}
base_rev=${1:-bdd55d9}
tag=${2:-red}
shift 2 || true
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
base=$HOME/cache/w77-fix-base
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=${RED_TARGET:-$HOME/cache/w77-fix-red-target}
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
bp="$base/research/probes/w77-fix"
mkdir -p "$bp/seam" "$bp/logs"
cp -r "$here/probe" "$here/seam-src" "$here/make-seam.sh" "$here/make-watch-seam.sh" "$bp/"
cp "$here/seam/Cargo.toml" "$here/seam/.gitignore" "$bp/seam/"
"$bp/make-seam.sh" "$base" > "$log/$tag-seam.txt" 2>&1 || exit 1
"$bp/make-watch-seam.sh" "$base" >> "$log/$tag-seam.txt" 2>&1 || exit 1
"$g" "$tag-build" cargo build --release --offline --features w71 --manifest-path "$bp/probe/Cargo.toml" || exit 1
cp "$T/release/w55-review-app-probe" "$T/release/w77-fix-$tag-probe" || exit 1
for grp in "$@"; do
  : > "$log/$tag-$grp.txt"
  "$T/release/w77-fix-$tag-probe" "$grp" >> "$log/$tag-$grp.txt" 2>&1; echo "exit $?" >> "$log/$tag-$grp.txt"
done
if [ "${RED_UNITS:-1}" = "1" ]; then
  python3 "$here/transplant.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
  "$g" "$tag-unit-app" cargo test --offline -p scode-app --lib w77_transplant --manifest-path "$base/Cargo.toml"
  "$g" "$tag-unit-workspace" cargo test --offline -p scode-workspace --lib w77_transplant --manifest-path "$base/Cargo.toml"
fi
rm -rf "$HOME/cache/w77-fix-base-files" && mkdir -p "$HOME/cache/w77-fix-base-files" && git -C "$root" archive "$base_rev" crates | tar -x -C "$HOME/cache/w77-fix-base-files" && python3 "$here/comments-check.py" "$HOME/cache/w77-fix-base-files" research/probes/w75-fix/logs/comments-w73-diff.txt > "$log/$tag-comments.txt" 2>&1
echo done > "$log/$tag-done.txt"
