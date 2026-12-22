#!/usr/bin/env bash
# Red proof: the probe groups built against a base tree in a scratch worktree
# ($HOME/cache/w80-review-app-base, removed on exit); the seam = the base's
# crates/scode-app/src + this probe's seam files. The w80 group is stripped there
# (it names AppEvent::DocumentClosed, which the base predates). UNITS transplants
# the closing wave's regression tests (read from the pinned HEAD worktree) into the
# base and runs them there. Own target dir per base rev (RED_TARGET; W75 fingerprint
# hazard).
set -uo pipefail
root=${ROOT:-/home/thragg/cache/w80-review-app-head}
main=${MAIN:-/home/thragg/nsh/scode}
base_rev=${1:?base rev}
tag=${2:?log tag}
shift 2
units=${UNITS:-none}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
base=$HOME/cache/w80-review-app-base
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=${RED_TARGET:-$HOME/cache/w80-review-app-red-target}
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
bp="$base/research/probes/w80-review-app"
mkdir -p "$bp/seam" "$bp/logs"
cp -r "$here/probe" "$here/seam-src" "$here/make-seam.sh" "$here/make-watch-seam.sh" "$bp/"
cp "$here/seam/Cargo.toml" "$here/seam/.gitignore" "$bp/seam/"
rm -f "$bp/probe/src/w80.rs" "$bp/seam-src/w80_seam.rs"
sed -i '/w80_seam.rs"/d; s/\\n#\[doc(hidden)\]\\npub mod w80_seam;//' "$bp/make-seam.sh"
if grep -q "w80_seam" "$bp/make-seam.sh" || ! grep -q "pub mod w79_seam;" "$bp/make-seam.sh" || ! grep -q "pub mod w55_seam;" "$bp/make-seam.sh"; then
  echo "make-seam strip failed" >&2
  exit 1
fi
python3 "$here/strip-w80.py" "$bp/probe/src/main.rs" || exit 1
if [ "$#" -gt 0 ]; then
  "$bp/make-seam.sh" "$base" > "$log/$tag-seam.txt" 2>&1 || { tail -20 "$log/$tag-seam.txt"; exit 1; }
  "$bp/make-watch-seam.sh" "$base" >> "$log/$tag-seam.txt" 2>&1 || exit 1
  "$g" "$tag-build" cargo build --release --offline --features w71 --manifest-path "$bp/probe/Cargo.toml" || exit 1
  cp "$T/release/w55-review-app-probe" "$T/release/w80-review-app-$tag-probe" || exit 1
  for grp in "$@"; do
    : > "$log/$tag-$grp.txt"
    "$T/release/w80-review-app-$tag-probe" "$grp" >> "$log/$tag-$grp.txt" 2>&1; echo "exit $?" >> "$log/$tag-$grp.txt"
  done
fi
case "$units" in
  w79)
    python3 "$here/transplant-w79.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
    "$g" "$tag-unit-app" cargo test --offline -p scode-app --lib w79_transplant --manifest-path "$base/Cargo.toml"
    ;;
  w77)
    python3 "$here/transplant.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
    "$g" "$tag-unit-app" cargo test --offline -p scode-app --lib w77_transplant --manifest-path "$base/Cargo.toml"
    "$g" "$tag-unit-workspace" cargo test --offline -p scode-workspace --lib w77_transplant --manifest-path "$base/Cargo.toml"
    ;;
  w75)
    python3 "$here/transplant-w75.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
    "$g" "$tag-unit-app" cargo test --offline -p scode-app --lib w75_transplant --manifest-path "$base/Cargo.toml"
    "$g" "$tag-unit-workspace" cargo test --offline -p scode-workspace --lib w73_translate_pairs --manifest-path "$base/Cargo.toml"
    ;;
  w73)
    python3 "$here/transplant-w73.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
    "$g" "$tag-unit-app" cargo test --offline -p scode-app --lib w74_transplant --manifest-path "$base/Cargo.toml"
    ;;
  none) ;;
  *) echo "unknown UNITS=$units" >&2; exit 2 ;;
esac
echo done > "$log/$tag-done.txt"
