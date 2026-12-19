#!/usr/bin/env bash
# Red proof: the W75 + W74 (+ earlier) probe groups built against the pre-fix tree
# (HEAD before the fix, 301fd58) in a scratch worktree under $HOME/cache; the seam
# from the base's crates/scode-app/src plus this probe's seam files (no transform:
# the base is the fix's start commit). Then the new unit tests (poll.rs w75_tests,
# watch.rs w73_translate_*) transplanted into the base and run there. Logs
# logs/red-*.txt; the worktree is removed before exit.
set -uo pipefail
root=/home/thragg/nsh/scode-wt-w75-fix
base_rev=${1:-301fd58}
shift || true
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
base=$HOME/cache/w75-fix-base
export TMPDIR=$HOME/cache/tmp
# Its own target dir: cargo's fingerprints compare source mtimes with the artifacts',
# so a base-worktree build inside the fix tree's target dir makes the fix tree's
# older-looking sources appear fresh (a stale binary, as hit once in this wave).
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$HOME/cache/w75-fix-red-target}
T=$CARGO_TARGET_DIR
cd "$root"
rm -rf "$base"
git worktree prune
git worktree add --detach "$base" "$base_rev" > "$log/red-worktree.txt" 2>&1 || exit 1
echo "base=$base_rev ($(git rev-parse "$base_rev")) ($(git log -1 --format=%s "$base_rev"))" >> "$log/red-worktree.txt"
cleanup() {
  git -C "$root" worktree remove --force "$base" >> "$log/red-worktree.txt" 2>&1
  git -C "$root" worktree prune
  echo "worktree removed" >> "$log/red-worktree.txt"
}
trap cleanup EXIT
bp="$base/research/probes/w75-fix"
mkdir -p "$bp/seam" "$bp/logs"
cp -r "$here/probe" "$here/seam-src" "$here/make-seam.sh" "$here/make-watch-seam.sh" "$bp/"
cp "$here/seam/Cargo.toml" "$here/seam/.gitignore" "$bp/seam/"
"$bp/make-seam.sh" "$base" > "$log/red-seam.txt" 2>&1 || exit 1
"$bp/make-watch-seam.sh" "$base" >> "$log/red-seam.txt" 2>&1 || exit 1
"$g" red-build cargo build --release --offline --features w71 --manifest-path "$bp/probe/Cargo.toml" || exit 1
cp "$T/release/w55-review-app-probe" "$T/release/w75-fix-red-probe"
for grp in "$@"; do
  : > "$log/red-$grp.txt"
  "$T/release/w75-fix-red-probe" "$grp" >> "$log/red-$grp.txt" 2>&1; echo "exit $?" >> "$log/red-$grp.txt"
done
if [ "${RED_UNITS:-1}" = "1" ]; then
  python3 "$here/transplant.py" "$root" "$base" > "$log/red-transplant.txt" 2>&1 || exit 1
  "$g" red-unit-app cargo test --offline -p scode-app --lib w75_transplant --manifest-path "$base/Cargo.toml"
  "$g" red-unit-workspace cargo test --offline -p scode-workspace --lib w73_translate_pairs --manifest-path "$base/Cargo.toml"
fi
grep -c W73_DEBUG_WATCH "$base/crates/scode-app/src/poll.rs" > "$log/red-debug-grep.txt" 2>&1
mkdir -p "$HOME/cache/w75-fix-base-files" && git -C "$root" archive "$base_rev" crates | tar -x -C "$HOME/cache/w75-fix-base-files" && python3 "$here/comments-check.py" "$HOME/cache/w75-fix-base-files" > "$log/red-comments.txt" 2>&1
echo done > "$log/red-done.txt"
