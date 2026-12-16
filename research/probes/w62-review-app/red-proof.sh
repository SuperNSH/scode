#!/usr/bin/env bash
# Red-proof of the W61 regression tests on the merge first parent (abaced2).
set -uo pipefail
root=/home/thragg/nsh/scode
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
base=$HOME/cache/w62-review-app-base
export CARGO_TARGET_DIR=$HOME/cache/w62-review-app-red-target
logdir=$here/logs
mkdir -p "$logdir"
first_parent=$(git -C "$root" log -1 --merges --format=%P | awk '{print $1}')
git -C "$root" worktree remove --force "$base" >/dev/null 2>&1 || true
rm -rf "$base"
git -C "$root" worktree add --detach "$base" "$first_parent" >/dev/null || exit 1
echo "worktree $base at $(git -C "$base" rev-parse --short HEAD) (merge first parent = $first_parent)" | tee "$logdir/red-proof-worktree.txt"
cp "$root/crates/scode-app/tests/w60_fix_app.rs" "$base/crates/scode-app/tests/w60_fix_app.rs"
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
start = head.index("#[cfg(test)]\nmod w60_tests {")
tblock = head[start:].rstrip() + "\n"
old = open(f"{base}/crates/scode-app/src/poll.rs").read()
assert "w60_tests" not in old
open(f"{base}/crates/scode-app/src/poll.rs", "w").write(old.rstrip("\n") + "\n\n" + tblock)
print("transplanted poll.rs w60_tests")

watch_head = open(f"{root}/crates/scode-workspace/src/watch.rs").read()
names = [
    "fn single_file_watcher_same_batch_rename_then_atomic_replace_retargets_and_reports_write()",
]
blocks = []
for name in names:
    marker = "    #[test]\n    " + name
    blocks.append(extract_block(watch_head, marker, "{"))
watch_old = open(f"{base}/crates/scode-workspace/src/watch.rs").read()
assert "single_file_watcher_same_batch_rename_then_atomic_replace" not in watch_old
idx = watch_old.rstrip().rfind("}")
insert = "\n".join(blocks)
open(f"{base}/crates/scode-workspace/src/watch.rs", "w").write(watch_old[:idx].rstrip() + "\n\n" + insert + "\n}\n")
print("transplanted watch.rs W61 test")
EOF
cd "$base"
"$g" red-w61-app cargo test --offline -p scode-app --test w60_fix_app
rc_app=$?
"$g" red-w61-poll cargo test --offline -p scode-app --lib w60_tests
rc_poll=$?
"$g" red-w61-watch cargo test --offline -p scode-workspace --lib single_file_watcher_same_batch_rename_then_atomic_replace
rc_watch=$?
echo "rcs app=$rc_app poll=$rc_poll watch=$rc_watch"
git -C "$root" worktree remove --force "$base"
echo "worktree removed: $(git -C "$root" worktree list | wc -l) worktree(s)"
