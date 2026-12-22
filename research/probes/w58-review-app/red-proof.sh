#!/usr/bin/env bash
# Red-proof of the W57 regression tests on 252d984^1 (e8a5109) in a scratch worktree.
set -uo pipefail
root=/home/thragg/nsh/scode
here=$(cd "$(dirname "$0")" && pwd)
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
export TMPDIR=$HOME/cache/tmp
export CARGO_TARGET_DIR=$HOME/cache/w58-review-app-red-target
export CARGO_BUILD_JOBS=3
base=$HOME/cache/w58-review-app-base
logdir=$here/logs
sha=${1:-$(git -C "$root" rev-parse 252d984^1)}
mkdir -p "$logdir" "$TMPDIR"
gate() {
  local waited=0 sib rcc avail
  while :; do
    sib=$(pgrep -x cargo | wc -l); rcc=$(pgrep -x rustc | wc -l)
    avail=$(awk '/MemAvailable/ {print int($2/1048576)}' /proc/meminfo)
    if [ "$sib" -eq 0 ] && [ "$rcc" -eq 0 ] && [ "$avail" -ge 3 ]; then break; fi
    if [ $((waited % 60)) -eq 0 ]; then echo "[waiting] sibling_cargo=$sib rustc=$rcc avail_gib=$avail"; fi
    sleep 5; waited=$((waited+5))
  done
}
gate
git -C "$root" worktree remove --force "$base" >/dev/null 2>&1 || true
rm -rf "$base"
git -C "$root" worktree add --detach "$base" "$sha" >/dev/null
echo "worktree $base at $(git -C "$base" rev-parse --short HEAD) (252d984^1 = $(git -C "$root" rev-parse --short 252d984^1))"
cp "$root/crates/scode-app/tests/w57_fix_app.rs" "$base/crates/scode-app/tests/w57_fix_app.rs"
python3 - "$root" "$base" <<'EOF'
import sys
root, base = sys.argv[1], sys.argv[2]

def extract_block(text, start_marker, brace_from):
    start = text.index(start_marker)
    i = text.index(brace_from, start)
    depth = 0
    in_str = False
    esc = False
    line_comment = False
    block_comment = False
    j = i
    while j < len(text):
        c = text[j]
        n = text[j+1] if j+1 < len(text) else ""
        if line_comment:
            if c == "\n": line_comment = False
        elif block_comment:
            if c == "*" and n == "/": block_comment = False; j += 1
        elif in_str:
            if esc: esc = False
            elif c == "\\": esc = True
            elif c == '"': in_str = False
        else:
            if c == "/" and n == "/": line_comment = True; j += 1
            elif c == "/" and n == "*": block_comment = True; j += 1
            elif c == '"': in_str = True
            elif c == "{": depth += 1
            elif c == "}":
                depth -= 1
                if depth == 0:
                    return text[start:j+1]
        j += 1
    raise SystemExit("unterminated block for " + start_marker)

head = open(f"{root}/crates/scode-app/src/poll.rs").read()
start = head.index("#[cfg(test)]\nmod w57_tests {")
tblock = head[start:].rstrip() + "\n"
old = open(f"{base}/crates/scode-app/src/poll.rs").read()
assert "w57_tests" not in old
open(f"{base}/crates/scode-app/src/poll.rs", "w").write(old.rstrip("\n") + "\n\n" + tblock)
print("transplanted poll.rs w57_tests")

watch_head = open(f"{root}/crates/scode-workspace/src/watch.rs").read()
names = [
    "fn single_file_watcher_under_default_ignored_component_reports_changes()",
    "fn backup_rename_then_rewrite_at_source_keeps_rename_and_source_event()",
]
blocks = []
for name in names:
    marker = "    #[test]\n    " + name
    blocks.append(extract_block(watch_head, marker, "{"))
watch_old = open(f"{base}/crates/scode-workspace/src/watch.rs").read()
assert "single_file_watcher_under_default_ignored_component" not in watch_old
idx = watch_old.rstrip().rfind("}")
insert = "\n".join("    " + b.strip() + "\n" for b in blocks)
# blocks already carry indentation; strip outer indent then re-indent uniformly
def indent(block):
    lines = block.splitlines()
    return "\n".join("    " + ln.strip() for ln in lines)
# Simpler: keep original block verbatim (already starts with 4 spaces)
insert = "\n".join(blocks)
open(f"{base}/crates/scode-workspace/src/watch.rs", "w").write(watch_old[:idx].rstrip() + "\n\n" + insert + "\n}\n")
print("transplanted watch.rs ignored-component and coalesce tests")
EOF
gate
(cd "$base" && cargo test --offline -p scode-app --test w57_fix_app 2>&1) > "$logdir/red-w57-app.txt" 2>&1
echo "app integration: $(grep 'test result' "$logdir/red-w57-app.txt" | tail -1)"
gate
(cd "$base" && cargo test --offline -p scode-app --lib w57_tests 2>&1) > "$logdir/red-w57-poll.txt" 2>&1
echo "poll unit: $(grep 'test result' "$logdir/red-w57-poll.txt" | tail -1)"
gate
(cd "$base" && cargo test --offline -p scode-workspace --lib single_file_watcher_under_default_ignored_component_reports_changes 2>&1) > "$logdir/red-w57-watch-ignore.txt" 2>&1
echo "watch ignore: $(grep 'test result' "$logdir/red-w57-watch-ignore.txt" | tail -1)"
gate
(cd "$base" && cargo test --offline -p scode-workspace --lib backup_rename_then_rewrite_at_source_keeps_rename_and_source_event 2>&1) > "$logdir/red-w57-watch-coalesce.txt" 2>&1
echo "watch coalesce: $(grep 'test result' "$logdir/red-w57-watch-coalesce.txt" | tail -1)"
echo "parent set_only present? $(grep -c 'fn set_only' "$base/crates/scode-workspace/src/watch.rs")"
git -C "$root" worktree remove --force "$base"
echo "worktree removed: $(git -C "$root" worktree list | wc -l) worktree(s)"
