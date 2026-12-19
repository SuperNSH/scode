#!/usr/bin/env bash
# Red proof, crate side only: scratch worktree at the merge's first parent,
# HEAD's transplantable W71 regression tests appended (transplant.py) and run
# there with cargo test; the worktree is removed before exit.
set -uo pipefail
root=${1:-/home/thragg/nsh/scode}
base_rev=${2:-$(git -C "$root" rev-parse cceff9d^1)}
here=$(cd "$(dirname "$0")" && pwd)
base=$HOME/cache/w72-review-app-base
g="$here/cargo-gated.sh"
log="$here/logs"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$HOME/cache/w72-review-app-target}
cd "$root"
rm -rf "$base"
git worktree prune
git worktree add --detach "$base" "$base_rev" > "$log/red-units-worktree.txt" 2>&1 || exit 1
echo "base=$base_rev" >> "$log/red-units-worktree.txt"
python3 "$here/transplant.py" "$root" "$base" >> "$log/red-units-worktree.txt" 2>&1
grep -c "#\[test\]" "$base/crates/scode-app/src/poll.rs" >> "$log/red-units-worktree.txt"
"$g" red-unit-app cargo test --offline --manifest-path "$base/Cargo.toml" -p scode-app --lib w72_transplant
"$g" red-unit-workspace cargo test --offline --manifest-path "$base/Cargo.toml" -p scode-workspace --lib w72_transplant
git worktree remove --force "$base" >> "$log/red-units-worktree.txt" 2>&1
git worktree prune
echo done > "$log/red-units-done.txt"
