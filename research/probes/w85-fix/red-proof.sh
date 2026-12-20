#!/usr/bin/env bash
# Red proof at a base revision: a scratch worktree ($HOME/cache/w85-fix-base, removed on exit); the
# W84 reviewer probe (this fix's copy, expectations as the reviewer wrote them or as the fix side
# corrected them) built from the base's crates/scode-app/src + this probe's seams, in the red
# target dir (RED_TARGET; the cited probe run reused the fix target's release deps through
# RED_TARGET=$HOME/cache/w85-fix-target), the groups run there; UNITS=w85 appends this tree's
# `w85_tests` modules (poll.rs, project.rs) to the base's files as `w85_transplant`
# (transplant-w85.py) and runs them there: the app code under test is the base's; each checkout's
# sources are touched so nothing stale looks fresh.
set -uo pipefail
root=${ROOT:-/home/thragg/nsh/scode-wt-w85-fix}
main=${MAIN:-/home/thragg/nsh/scode}
base_rev=${1:?base rev}
tag=${2:?log tag}
shift 2
units=${UNITS:-none}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
base=$HOME/cache/w85-fix-base
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=${RED_TARGET:-/home/thragg/cache/w85-fix-red-target}
T=$CARGO_TARGET_DIR
cd "$main"
rm -rf "$base"
git worktree prune
: > "$log/$tag-worktree.txt"
git worktree add --detach "$base" "$base_rev" >> "$log/$tag-worktree.txt" 2>&1 || exit 1
echo "base=$base_rev ($(git rev-parse "$base_rev")) ($(git log -1 --format=%s "$base_rev"))" >> "$log/$tag-worktree.txt"
cleanup() {
  git -C "$main" worktree remove --force "$base" >> "$log/$tag-worktree.txt" 2>&1
  git -C "$main" worktree prune
  echo "worktree removed $(date +%T)" >> "$log/$tag-worktree.txt"
}
trap cleanup EXIT
find "$base/crates" -name '*.rs' -exec touch {} +
find "$base/crates" -name 'Cargo.toml' -exec touch {} +
bp="$base/research/probes/${PROBE_NAME:-w85-fix}"
mkdir -p "$bp/seam" "$bp/logs"
cp -r "$here/probe" "$here/seam-src" "$bp/"
cp "$here/seam/Cargo.toml" "$bp/seam/"
cp "$here"/make-seam.sh "$here"/make-watch-seam.sh "$here"/strip-w84.py "$here"/transplant-w85.py "$here"/willrename_slow.py "$bp/"
STRIP=${STRIP:-} "$bp/make-seam.sh" "$base" > "$log/$tag-seam.txt" 2>&1 || { tail -20 "$log/$tag-seam.txt"; exit 1; }
"$bp/make-watch-seam.sh" "$base" >> "$log/$tag-seam.txt" 2>&1 || exit 1
cd "$base"
if [ "$#" -gt 0 ]; then
  "$g" "$tag-build" cargo build --release --offline --features w71,w83 --manifest-path "$bp/probe/Cargo.toml" || exit 1
  cp "$T/release/w55-review-app-probe" "$T/release/w85-base-$tag-probe" || exit 1
  export W80_FAKE_SERVER="$here/willrename_slow.py" W82_FAKE_SERVER="$here/willrename_slow.py"
  for grp in "$@"; do
    : > "$log/$tag-$grp.txt"
    "$T/release/w85-base-$tag-probe" "$grp" >> "$log/$tag-$grp.txt" 2>&1; echo "exit $?" >> "$log/$tag-$grp.txt"
  done
fi
case "$units" in
  w85)
    python3 "$here/transplant-w85.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
    "$g" "$tag-unit-app" cargo test --offline -p scode-app --lib w85_transplant --manifest-path "$base/Cargo.toml"
    ;;
  none) ;;
  *) echo "unknown UNITS=$units" >&2; exit 2 ;;
esac
echo done > "$log/$tag-done.txt"
