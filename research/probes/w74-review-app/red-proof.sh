#!/usr/bin/env bash
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
base_rev=${1:-38fd507^1}
shift || true
root=/home/thragg/nsh/scode
g="$here/cargo-gated.sh"
log="$here/logs"
base=$HOME/cache/w74-review-app-base
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/home/thragg/cache/w74-review-target}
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
bp="$base/research/probes/w74-review-app"
mkdir -p "$bp/seam" "$bp/logs"
cp -r "$here/probe" "$here/seam-src" "$here/make-seam.sh" "$here/make-watch-seam.sh" "$bp/"
cp "$here/seam/Cargo.toml" "$here/seam/.gitignore" "$bp/seam/"
python3 "$here/base-transform.py" "$bp/seam-src/w55_seam.rs" "$bp/seam-src/w74_seam.rs" "$bp/seam/Cargo.toml" "$bp/probe/src/w74.rs" || exit 1
"$bp/make-seam.sh" "$base" > "$log/red-seam.txt" 2>&1 || exit 1
"$bp/make-watch-seam.sh" "$base" >> "$log/red-seam.txt" 2>&1 || exit 1
"$g" red-build cargo build --release --offline --features w71 --manifest-path "$bp/probe/Cargo.toml" || exit 1
cp "$T/release/w55-review-app-probe" "$T/release/w74-review-app-red-probe"
for grp in "$@"; do
  : > "$log/red-$grp.txt"
  "$T/release/w74-review-app-red-probe" "$grp" >> "$log/red-$grp.txt" 2>&1; echo "exit $?" >> "$log/red-$grp.txt"
done
if [ "${RED_UNITS:-1}" = "1" ]; then
  python3 "$here/transplant.py" "$root" "$base" > "$log/red-transplant.txt" 2>&1 || exit 1
  "$g" red-unit-app cargo test --offline -p scode-app --lib w74_transplant --manifest-path "$base/Cargo.toml"
fi
echo done > "$log/red-done.txt"
