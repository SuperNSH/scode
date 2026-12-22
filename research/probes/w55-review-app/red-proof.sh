#!/usr/bin/env bash
# Red-proof of the W54 regression tests on the merge's first parent (7909e1c^1 = 8ce4a92), in a
# scratch worktree under $HOME/cache (never /tmp); one cargo at a time; >= 3 GiB MemAvailable.
# Read-only on the repo checkout: every transplant happens inside the scratch worktree only.
#   1. crates/scode-app/tests/w54_fix_app.rs (12 integration tests) copied verbatim
#   2. the three w53_06_* tests of poll.rs `w54_tests` (the w53_07 test and the fs.rs/watch.rs unit
#      tests name API that does not exist on the parent, so they cannot compile there: red by
#      construction; the W53 probe covers those two rows on the parent, step 4)
#   3. scode-lsp decode_prepare_rename_null_is_not_renameable appended to the parent's test module
#   4. the W53 probe with the W54 expectations (research/probes/w55-review-app/closure/w53-review-app,
#      seam built from the parent's source) run against the parent
set -uo pipefail
root=/home/thragg/nsh/scode
here=$(cd "$(dirname "$0")" && pwd)
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w55-review-app-red-target
export CARGO_BUILD_JOBS=3
base=$HOME/cache/w55-review-app-base
logdir=$HOME/cache/w55-logs
mkdir -p "$logdir" "$TMPDIR"

gate() {
  local waited=0 sib rcc avail
  while :; do
    sib=$(pgrep -x cargo | wc -l); rcc=$(pgrep -x rustc | wc -l)
    avail=$(awk '/MemAvailable/ {print int($2/1048576)}' /proc/meminfo)
    if [ "$sib" -eq 0 ] && [ "$rcc" -eq 0 ] && [ "$avail" -ge 3 ]; then break; fi
    sleep 5; waited=$((waited+5))
  done
}

sha=${1:-8ce4a92}
gate
git -C "$root" worktree remove --force "$base" >/dev/null 2>&1 || true
git -C "$root" worktree add --detach "$base" "$sha" >/dev/null
echo "worktree $base at $(git -C "$base" rev-parse --short HEAD) (merge^1 of 7909e1c = $(git -C "$root" rev-parse --short 7909e1c^1))"
cp "$root/crates/scode-app/tests/w54_fix_app.rs" "$base/crates/scode-app/tests/w54_fix_app.rs"
python3 - "$root" "$base" <<'EOF'
import sys
root, base = sys.argv[1], sys.argv[2]
head = open(f"{root}/crates/scode-app/src/poll.rs").read()
start = head.index("#[cfg(test)]\nmod w54_tests {")
block = head[start:]
cut = block.index("    struct NoUnboundedReadDirFs {")
block = block[:cut].rstrip() + "\n}\n"
assert "w53_06_" in block and "NoUnboundedReadDirFs" not in block
old = open(f"{base}/crates/scode-app/src/poll.rs").read()
assert "w54_tests" not in old
open(f"{base}/crates/scode-app/src/poll.rs", "w").write(old.rstrip("\n") + "\n\n" + block)
print("transplanted poll.rs w54_tests (w53_06_* only)")
h = open(f"{root}/crates/scode-lsp/src/client.rs").read()
s = h.index("    #[test]\n    fn decode_prepare_rename_null_is_not_renameable()")
e = h.index("    #[test]", s + 10)
tblock = h[s:e]
o = open(f"{base}/crates/scode-lsp/src/client.rs").read()
assert "decode_prepare_rename_null_is_not_renameable" not in o
idx = o.rstrip().rfind("}")
open(f"{base}/crates/scode-lsp/src/client.rs", "w").write(o[:idx] + "\n" + tblock + "}\n")
print("transplanted client.rs null-prepare test")
EOF
gate
(cd "$base" && cargo test --offline -p scode-app --test w54_fix_app 2>&1 | grep -E "^test |test result|panicked at|^error") > "$logdir/red-w54-app.txt" 2>&1
echo "w54 app tests: $(grep 'test result' "$logdir/red-w54-app.txt")"
gate
(cd "$base" && cargo test --offline -p scode-app --lib w54_tests 2>&1 | grep -E "^test |test result|panicked at|^error|left:|right:" | head -40) > "$logdir/red-w54-poll.txt" 2>&1
echo "w54 poll tests: $(grep 'test result' "$logdir/red-w54-poll.txt")"
gate
(cd "$base" && cargo test --offline -p scode-lsp --lib decode_prepare_rename 2>&1 | grep -E "^test |test result|panicked at|^error" | head -20) > "$logdir/red-w54-lsp.txt" 2>&1
echo "w54 lsp tests: $(grep 'test result' "$logdir/red-w54-lsp.txt")"
gate
mkdir -p "$base/research/probes/w55-review-app/closure"
cp -r "$here/closure/w53-review-app" "$base/research/probes/w55-review-app/closure/w53-review-app"
rm -rf "$base/research/probes/w55-review-app/closure/w53-review-app/logs"
"$base/research/probes/w55-review-app/closure/w53-review-app/make-seam.sh" "$base" > "$logdir/red-w54-seam.txt" 2>&1
(cd "$base" && cargo build --release --offline --manifest-path research/probes/w55-review-app/closure/w53-review-app/probe/Cargo.toml 2>&1 | tail -3) > "$logdir/red-w54-probe-build.txt" 2>&1
echo "w53 probe on the parent: build $(tail -1 "$logdir/red-w54-probe-build.txt")"
(cd "$base" && "$CARGO_TARGET_DIR/release/w53-review-app-probe" 2>&1) > "$logdir/red-w54-probe.txt" 2>&1
echo "w53 probe on the parent: $(grep '^FAILURES' "$logdir/red-w54-probe.txt")"
(cd "$base" && "$CARGO_TARGET_DIR/release/w53-review-app-probe" prepnull-rename 2>&1 | tail -3) > "$logdir/red-w54-prepnull.txt" 2>&1
echo "prepnull on the parent: $(grep -E 'exit|PASS|FAIL' "$logdir/red-w54-prepnull.txt" | tail -1)"
gate
git -C "$root" worktree remove --force "$base"
echo "worktree removed: $(git -C "$root" worktree list | wc -l) worktree(s)"
