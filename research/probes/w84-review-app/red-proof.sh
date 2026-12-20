#!/usr/bin/env bash
# Red proof at a base revision: a scratch worktree ($HOME/cache/w84-review-app-base, removed on
# exit); the seam = the base's crates/scode-app/src + this probe's seam files, built without the
# seam's `w83` feature (the W83-only helpers are compiled out; STRIP=w82 drops the w84 + w82
# groups and seams, STRIP=w80 the w80 group too: bases that predate them) in the red target dir
# (RED_TARGET: the audit target, whose dependency artifacts every base reuses); the groups run there. UNITS transplants the pinned HEAD's regression tests of a
# closing wave into the base and runs them there: the app code under test is the base's. Each
# checkout's sources are touched so nothing stale looks fresh.
set -uo pipefail
root=${ROOT:-/home/thragg/cache/w84-review-app-head}
main=${MAIN:-/home/thragg/nsh/scode}
base_rev=${1:?base rev}
tag=${2:?log tag}
shift 2
units=${UNITS:-none}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
base=$HOME/cache/w84-review-app-base
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=${RED_TARGET:-/home/thragg/cache/w84-review-app-target}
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
bp="$base/research/probes/w84-review-app"
mkdir -p "$bp/seam" "$bp/logs"
cp -r "$here/probe" "$here/seam-src" "$bp/"
cp "$here"/make-seam.sh "$here"/make-watch-seam.sh "$here"/strip-w84.py "$here"/transplant*.py "$here"/willrename_slow.py "$bp/"
cp "$here/seam/Cargo.toml" "$bp/seam/"
python3 "$here/strip-w84.py" "$bp/probe/src/main.rs" ${STRIP:-} || exit 1
STRIP=${STRIP:-} "$bp/make-seam.sh" "$base" > "$log/$tag-seam.txt" 2>&1 || { tail -20 "$log/$tag-seam.txt"; exit 1; }
"$bp/make-watch-seam.sh" "$base" >> "$log/$tag-seam.txt" 2>&1 || exit 1
cd "$base"
if [ "$#" -gt 0 ]; then
  "$g" "$tag-build" cargo build --release --offline --features w71 --manifest-path "$bp/probe/Cargo.toml" || exit 1
  cp "$T/release/w55-review-app-probe" "$T/release/w84-base-$tag-probe" || exit 1
  for grp in "$@"; do
    : > "$log/$tag-$grp.txt"
    "$T/release/w84-base-$tag-probe" "$grp" >> "$log/$tag-$grp.txt" 2>&1; echo "exit $?" >> "$log/$tag-$grp.txt"
  done
fi
case "$units" in
  w83)
    python3 "$here/transplant-w83.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
    "$g" "$tag-unit-app" cargo test --offline -p scode-app --lib w83_transplant --manifest-path "$base/Cargo.toml"
    ;;
  w81)
    python3 "$here/transplant-w81.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
    "$g" "$tag-unit-app" cargo test --offline -p scode-app --lib w81_transplant --manifest-path "$base/Cargo.toml"
    ;;
  w79b)
    python3 "$here/transplant-w79b.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
    "$g" "$tag-unit-app" cargo test --offline -p scode-app --lib w79b_transplant --manifest-path "$base/Cargo.toml"
    "$g" "$tag-unit-proptest" cargo test --offline -p scode-app --lib w79_transplant::w79_random_rename_batches_keep_one_document_per_path --manifest-path "$base/Cargo.toml"
    ;;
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
    "$g" "$tag-unit-workspace" cargo test --offline -p scode-workspace --lib w73_translate_pairs_unpaired_halves_by_kernel_cookie_only --manifest-path "$base/Cargo.toml"
    ;;
  w73)
    python3 "$here/transplant-w73.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
    "$g" "$tag-unit-app" cargo test --offline -p scode-app --lib w74_transplant --manifest-path "$base/Cargo.toml"
    ;;
  none) ;;
  *) echo "unknown UNITS=$units" >&2; exit 2 ;;
esac
echo done > "$log/$tag-done.txt"
