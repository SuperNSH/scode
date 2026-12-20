#!/usr/bin/env bash
set -uo pipefail
root=${ROOT:-/home/thragg/nsh/scode-wt-w79-fix}
base_rev=${1:-bdd55d9}
trials=${2:-14}
start=${3:-30}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
base=$HOME/cache/w79-fix-base-fuzz
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w79-fix-red-target-fuzz
T=$CARGO_TARGET_DIR
export SCRATCH=$HOME/cache/w79-fix-fuzz-work-base
cd "$root"
rm -rf "$base"
git worktree prune
: > "$log/red-fuzz-worktree.txt"
git worktree add --detach "$base" "$base_rev" >> "$log/red-fuzz-worktree.txt" 2>&1 || exit 1
cleanup() {
  git -C "$root" worktree remove --force "$base" >> "$log/red-fuzz-worktree.txt" 2>&1
  git -C "$root" worktree prune
  echo "worktree removed" >> "$log/red-fuzz-worktree.txt"
}
trap cleanup EXIT
mkdir -p "$base/research/probes/w79-fix"
cp -r "$here/fuzz" "$base/research/probes/w79-fix/fuzz"
"$g" red-fuzz-build cargo build --release --offline --manifest-path "$base/research/probes/w79-fix/fuzz/Cargo.toml" || exit 1
"$g" red-fuzz-extended2 "$T/release/w55-fuzz" 20261215 "$trials" 34 "$start"
echo done > "$log/red-fuzz-done.txt"
