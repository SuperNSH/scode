#!/usr/bin/env bash
# Red-proof of the W63 regression tests on the merge first parent (ae4a22a^1).
set -uo pipefail
root=/home/thragg/nsh/scode
here=$(cd "$(dirname "$0")" && pwd)
g="$here/cargo-gated.sh"
base=$HOME/cache/w64-review-app-base
export CARGO_TARGET_DIR=$HOME/cache/w64-review-app-red-target
logdir=$here/logs
mkdir -p "$logdir"
first_parent=$(git -C "$root" rev-parse ae4a22a^1)
git -C "$root" worktree remove --force "$base" >/dev/null 2>&1 || true
rm -rf "$base"
git -C "$root" worktree add --detach "$base" "$first_parent" >/dev/null || exit 1
echo "worktree $base at $(git -C "$base" rev-parse --short HEAD) (ae4a22a^1 = $first_parent)" | tee "$logdir/red-proof-worktree.txt"
cp "$root/crates/scode-app/tests/w62_fix_app.rs" "$base/crates/scode-app/tests/w62_fix_app.rs"
python3 - "$root" "$base" <<'PY'
import sys
root, base = sys.argv[1], sys.argv[2]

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

def remove_block(text, marker, include_attr=False):
    start = text.index(marker)
    if include_attr:
        attr = text.rfind("#[test]", 0, start)
        if attr != -1 and text[attr:start].strip() == "#[test]":
            start = attr
    end = find_brace(text, start)
    return text[:start] + text[end+1:]

head = open(f"{root}/crates/scode-app/src/poll.rs").read()
start = head.index("#[cfg(test)]\nmod w62_tests {")
tblock = head[start:].rstrip() + "\n"
tblock = remove_block(tblock, "    fn held_len(")
tblock = remove_block(tblock, "    fn w62_02_hold_clears_on_source_reappearance_reload_and_resolve(", include_attr=True)
old = open(f"{base}/crates/scode-app/src/poll.rs").read()
assert "w62_tests" not in old
open(f"{base}/crates/scode-app/src/poll.rs", "w").write(old.rstrip("\n") + "\n\n" + tblock)
print("transplanted poll.rs w62_tests primary regressions")

watch_head = open(f"{root}/crates/scode-workspace/src/watch.rs").read()
names = [
    "fn w62_03_single_file_created_only_sibling_fallback_does_not_hijack()",
    "fn w62_03_single_file_fallback_requires_overwrite_shape_and_rejects_ambiguity()",
    "fn w62_04_old_name_recreate_emits_no_synthetic_modified_at_new_name()",
]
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
print("transplanted watch.rs W63 regression tests")
PY
cd "$base"
"$g" red-w63-app cargo test --offline -p scode-app --test w62_fix_app
rc_app=$?
"$g" red-w63-poll cargo test --offline -p scode-app --lib poll::w62_tests
rc_poll=$?
"$g" red-w63-watch cargo test --offline -p scode-workspace --lib w62_0
rc_watch=$?
echo "rcs app=$rc_app poll=$rc_poll watch=$rc_watch"
git -C "$root" worktree remove --force "$base"
echo "worktree removed: $(git -C "$root" worktree list | wc -l) worktree(s)"
