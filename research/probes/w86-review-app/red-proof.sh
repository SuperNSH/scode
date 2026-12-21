#!/usr/bin/env bash
# Red proof at a base revision: a scratch worktree ($HOME/cache/w86-review-app-base, removed on
# exit); the seam = the base's crates/scode-app/src + this probe's seam files; the probe built from
# it (FEATURES: w71,w83, or w71 on bases before W83; STRIP=w86 drops the w86 group — bases without
# the detached document —, STRIP=w82 also the w84 + w82 groups and seams, STRIP=w80 the w80 group
# too) in the audit target (RED_TARGET); the groups run there. UNITS transplants the pinned HEAD's
# regression tests of a closing wave into the base (as *_transplant) and runs them there: the app
# code under test is the base's. Each checkout's sources are touched so nothing stale looks fresh.
set -uo pipefail
root=${ROOT:-$HOME/cache/w86-review-app-head}
main=${MAIN:-/home/thragg/nsh/scode}
base_rev=${1:?base rev}
tag=${2:?log tag}
shift 2
units=${UNITS:-none}
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
log="$here/logs"
base=$HOME/cache/w86-review-app-base
features=${FEATURES:-w71,w83}
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=${RED_TARGET:-/home/thragg/cache/w86-review-app-target}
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
# SRC: the probe sources to build (default: this probe's). SEAMS_84=1 replaces the seam files the
# W85 fix side changed (w79, w82, w84, w84_poll) by the W84 reviewer's pre-W85 copies, so the seam
# compiles on a base without the detached document and BatchRename.group.
src=${SRC:-$here}
w84=${W84_PROBE:-/home/thragg/nsh/scode/research/probes/w84-review-app}
bp="$base/research/probes/w86-review-app"
mkdir -p "$bp/seam" "$bp/logs"
cp -r "$src/probe" "$src/seam-src" "$bp/"
if [ "${SEAMS_84:-0}" = "1" ]; then
  for f in w79_seam.rs w82_seam.rs w84_seam.rs w84_poll_seam.rs; do cp "$w84/seam-src/$f" "$bp/seam-src/$f"; done
fi
if [ ! -f "$bp/seam-src/w86_seam.rs" ]; then cp "$here/seam-src/w86_seam.rs" "$bp/seam-src/"; fi
cp "$here/seam/Cargo.toml" "$bp/seam/"
cp "$here"/make-seam.sh "$here"/make-watch-seam.sh "$here"/transplant*.py "$here"/willrename_slow.py "$here"/lsp_record.py "$bp/"
cp "$src/strip-w84.py" "$bp/strip-w84.py"
python3 "$bp/strip-w84.py" "$bp/probe/src/main.rs" ${STRIP:-} > "$log/$tag-strip.txt" 2>&1 || { cat "$log/$tag-strip.txt"; exit 1; }
STRIP=${STRIP:-} "$bp/make-seam.sh" "$base" > "$log/$tag-seam.txt" 2>&1 || { tail -20 "$log/$tag-seam.txt"; exit 1; }
"$bp/make-watch-seam.sh" "$base" >> "$log/$tag-seam.txt" 2>&1 || exit 1
cd "$base"
if [ "$#" -gt 0 ]; then
  "$g" "$tag-build" cargo build --release --offline --features "$features" --manifest-path "$bp/probe/Cargo.toml" || exit 1
  cp "$T/release/w55-review-app-probe" "$T/release/w86-base-$tag-probe" || exit 1
  export W80_FAKE_SERVER="$bp/willrename_slow.py" W82_FAKE_SERVER="$bp/willrename_slow.py" W86_FAKE_SERVER="$bp/lsp_record.py"
  for grp in "$@"; do
    : > "$log/$tag-$grp.txt"
    "$T/release/w86-base-$tag-probe" "$grp" >> "$log/$tag-$grp.txt" 2>&1; echo "exit $?" >> "$log/$tag-$grp.txt"
  done
fi
# The workspace test whose step "recreate, then external rename" timed out in this audit's first
# guard run (w46_fix_app::attack_ext_delete_clean_doc_in_renamed_folder_marks_deleted_on_disk),
# built at the base and run standalone W46_RUNS times there: is the race W85's or older?
w46_at_base() {
  local here="$1" log="$2" tag="$3" base="$4" T="$5" rev="$6"
  "$g" "$tag-w46-build" cargo test --offline -p scode-app --test w46_fix_app --no-run --manifest-path "$base/Cargo.toml" || return 1
  local bin
  bin=$(ls -t "$T"/debug/build/scode-app/*/out/w46_fix_app-* "$T"/debug/build/scode-app-*/out/w46_fix_app-* 2>/dev/null | while read -r f; do [ -x "$f" ] && [ "${f##*.}" != "d" ] && echo "$f" && break; done)
  [ -n "$bin" ] || { echo "no w46_fix_app binary under $T" >> "$log/$tag-w46.txt"; return 1; }
  local pass=0 fail=0 runs=${W46_RUNS:-60}
  for i in $(seq 1 "$runs"); do
    if TMPDIR=$HOME/cache/tmp timeout 120 "$bin" attack_ext_delete_clean_doc_in_renamed_folder_marks_deleted_on_disk >/dev/null 2>&1; then pass=$((pass+1)); else fail=$((fail+1)); fi
  done
  echo "w46 shape at $rev: runs=$runs pass=$pass fail=$fail binary=$bin $(date +%T)" | tee -a "$log/$tag-w46.txt"
}
case "$units" in
  w85)
    python3 "$here/transplant-w85.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
    "$g" "$tag-unit-app" cargo test --offline -p scode-app --lib w85_transplant --manifest-path "$base/Cargo.toml"
    w46_at_base "$here" "$log" "$tag" "$base" "$T" "$base_rev"
    ;;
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
    python3 "$here/transplant-w77.py" "$root" "$base" > "$log/$tag-transplant.txt" 2>&1 || exit 1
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
