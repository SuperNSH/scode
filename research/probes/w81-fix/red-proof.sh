#!/usr/bin/env bash
# Red proof: the W80 reviewer's probe (this fix-side copy, every group unchanged) built from
# the base tree (the fix's start commit 79ffb6c = feat/root-core HEAD) in a scratch worktree
# ($HOME/cache/w81-fix-base, removed on exit): the seam = the base's crates/scode-app/src +
# this probe's seam files. UNITS=w81 transplants the fix tree's `w81_tests` (project.rs) into
# the base as `w81_transplant` and runs them there, with the fix tree's mock server
# (crates/scode-lsp/src/mock_server.rs, test support: the SCODE_MOCK_WILLRENAME_MS delay) copied
# over the base's so the slow-willRename script exists. Own target dir (RED_TARGET), so no
# base artifact is ever mistaken for a fix artifact (the W75 fingerprint hazard).
set -uo pipefail
root=${ROOT:-/home/thragg/nsh/scode-wt-w81-fix}
base_rev=${1:?base rev}
tag=${2:?log tag}
shift 2
units=${UNITS:-none}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
base=$HOME/cache/w81-fix-base
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=${RED_TARGET:-$HOME/cache/w81-fix-red-target}
T=$CARGO_TARGET_DIR
export W80_FAKE_SERVER="$here/willrename_slow.py"
cd "$root"
rm -rf "$base"
git worktree prune
: > "$log/$tag-worktree.txt"
git worktree add --detach "$base" "$base_rev" >> "$log/$tag-worktree.txt" 2>&1 || exit 1
echo "base=$base_rev ($(git rev-parse "$base_rev")) ($(git log -1 --format=%s "$base_rev"))" >> "$log/$tag-worktree.txt"
cleanup() {
  git -C "$root" worktree remove --force "$base" >> "$log/$tag-worktree.txt" 2>&1
  git -C "$root" worktree prune
  echo "worktree removed $(date +%T)" >> "$log/$tag-worktree.txt"
}
trap cleanup EXIT
bp="$base/research/probes/w81-fix"
mkdir -p "$bp"
rsync -a --exclude 'seam/src/' --exclude 'logs/' "$here/" "$bp/"
"$bp/make-seam.sh" "$base" > "$log/$tag-seam.txt" 2>&1 || { tail -20 "$log/$tag-seam.txt"; exit 1; }
"$bp/make-watch-seam.sh" "$base" >> "$log/$tag-seam.txt" 2>&1 || exit 1
cd "$base"
if [ "$#" -gt 0 ]; then
  "$g" "$tag-build" cargo build --release --offline --features w71 --manifest-path "$bp/probe/Cargo.toml" || exit 1
  cp "$T/release/w55-review-app-probe" "$T/release/w81-base-probe" || exit 1
  for grp in "$@"; do
    : > "$log/$tag-$grp.txt"
    "$T/release/w81-base-probe" "$grp" >> "$log/$tag-$grp.txt" 2>&1; echo "exit $?" >> "$log/$tag-$grp.txt"
  done
fi
case "$units" in
  w81)
    python3 "$here/transplant.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
    "$g" "$tag-unit-app" cargo test --offline -p scode-app --lib w81_transplant --manifest-path "$base/Cargo.toml"
    ;;
  none) ;;
  *) echo "unknown UNITS=$units" >&2; exit 2 ;;
esac
echo done > "$log/$tag-done.txt"
