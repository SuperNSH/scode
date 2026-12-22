#!/usr/bin/env bash
# Red-proof of the W65 regression tests on the merge first parent (becec10^1).
set -uo pipefail
root=/home/thragg/nsh/scode
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
base=$HOME/cache/w66-review-app-base
export CARGO_TARGET_DIR=$HOME/cache/w66-review-app-red-target
logdir=$here/logs
mkdir -p "$logdir"
first_parent=$(git -C "$root" rev-parse becec10^1)
git -C "$root" worktree remove --force "$base" >/dev/null 2>&1 || true
rm -rf "$base"
git -C "$root" worktree add --detach "$base" "$first_parent" >/dev/null || exit 1
echo "worktree $base at $(git -C "$base" rev-parse --short HEAD) (becec10^1 = $first_parent)" | tee "$logdir/red-proof-worktree.txt"
cp "$root/crates/scode-app/tests/w64_fix_app.rs" "$base/crates/scode-app/tests/w64_fix_app.rs"
python3 - "$root" "$base" <<'PY'
import sys
root, base = sys.argv[1], sys.argv[2]

head = open(f"{root}/crates/scode-app/src/poll.rs").read()
start = head.index("#[cfg(test)]\nmod w64_tests {")
tblock = head[start:].rstrip() + "\n"
old_helper = '''    fn held_is_empty(app: &App, doc: DocHandle) -> bool {
        app.state.lock().docs.get(&doc).is_some_and(|entry| {
            entry.held_backups.is_empty() && entry.held_backup_contents.is_empty()
        })
    }'''
new_helper = '''    fn held_is_empty(app: &App, doc: DocHandle) -> bool {
        app.state.lock().docs.get(&doc).is_some_and(|entry| {
            entry.held_backups.is_empty()
        })
    }'''
assert old_helper in tblock
tblock = tblock.replace(old_helper, new_helper)
old = open(f"{base}/crates/scode-app/src/poll.rs").read()
assert "w64_tests" not in old
open(f"{base}/crates/scode-app/src/poll.rs", "w").write(old.rstrip("\n") + "\n\n" + tblock)
print("transplanted poll.rs w64_tests")

watch_head = open(f"{root}/crates/scode-workspace/src/watch.rs").read()
names = [
    "fn w64_03_old_name_recreate_with_atomic_replace_retargets_and_reports_write()",
    "fn w64_04_fallback_rejects_unrelated_sibling_overwrite_after_rename_delete()",
    "fn w64_03_old_name_recreate_with_ambiguous_overwrite_rescans()",
]

def find_brace(text, start):
    i = text.index("{", start)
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
                    return j
        j += 1
    raise SystemExit("unterminated brace")

blocks = []
for name in names:
    marker = "    #[test]\n    " + name
    start = watch_head.index(marker)
    end = find_brace(watch_head, start)
    blocks.append(watch_head[start:end+1])
watch_old = open(f"{base}/crates/scode-workspace/src/watch.rs").read()
for name in names:
    assert name.split("(")[0].split()[-1] not in watch_old
idx = watch_old.rstrip().rfind("}")
insert = "\n".join(blocks)
open(f"{base}/crates/scode-workspace/src/watch.rs", "w").write(watch_old[:idx].rstrip() + "\n\n" + insert + "\n}\n")
print("transplanted watch.rs W65 regression tests")
PY
cd "$base"
"$g" red-w65-app cargo test --offline -p scode-app --test w64_fix_app
rc_app=$?
"$g" red-w65-poll cargo test --offline -p scode-app --lib poll::w64_tests
rc_poll=$?
"$g" red-w65-watch cargo test --offline -p scode-workspace --lib w64_0
rc_watch=$?
echo "rcs app=$rc_app poll=$rc_poll watch=$rc_watch"
git -C "$root" worktree remove --force "$base"
echo "worktree removed: $(git -C "$root" worktree list | wc -l) worktree(s)"
