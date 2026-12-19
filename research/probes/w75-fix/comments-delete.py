#!/usr/bin/env python3
# R-08: delete every comment line the W73 diff added (the reviewer's list) that
# is not the `///` block of an exported item (those `missing_docs` requires).
# Lines are matched by text, so the script runs after the code changes.
import re
import sys

root = sys.argv[1] if len(sys.argv) > 1 else "."
sys.path.insert(0, f"{root}/research/probes/w75-fix")
listing = open(f"{root}/research/probes/w75-fix/logs/comments-w73-diff.txt").read().splitlines()
entries = []
for line in listing:
    if line.startswith("## ") or not re.match(r"^[a-z]", line):
        continue
    path, _, rest = line.partition(":")
    _, _, text = rest.partition(": ")
    entries.append((path, text))


def indent(line):
    return len(line) - len(line.lstrip())


def item_required(lines, index):
    depth = indent(lines[index])
    nxt = index + 1
    while nxt < len(lines) and (lines[nxt].lstrip().startswith("#[") or lines[nxt].strip() == ""):
        nxt += 1
    if nxt >= len(lines):
        return False
    target = lines[nxt]
    if re.match(r"^\s*pub(\(|\s)", target):
        return True
    inner = indent(target)
    for back in range(index - 1, -1, -1):
        prev = lines[back]
        if prev.strip() and indent(prev) < inner:
            return re.match(r"^\s*pub (enum|trait)\b", prev) is not None or bool(
                re.match(r"^\s*pub(\(|\s)", prev)
            ) and prev.rstrip().endswith("{")
    return False


def block_required(lines, index):
    start = index
    while start > 0 and lines[start - 1].lstrip().startswith("///"):
        start -= 1
    end = index
    while end + 1 < len(lines) and lines[end + 1].lstrip().startswith("///"):
        end += 1
    return item_required(lines, end)


by_file = {}
for path, text in entries:
    by_file.setdefault(path, set()).add(text.strip())
deleted = 0
kept = 0
for path, texts in by_file.items():
    full = f"{root}/{path}"
    lines = open(full).read().splitlines(keepends=True)
    out = []
    for i, line in enumerate(lines):
        if line.strip() in texts and re.match(r"^\s*//", line):
            if block_required(lines, i):
                kept += 1
                out.append(line)
            else:
                deleted += 1
            continue
        out.append(line)
    open(full, "w").write("".join(out))
print(f"deleted={deleted} kept_pub={kept}")
