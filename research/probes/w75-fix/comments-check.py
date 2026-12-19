#!/usr/bin/env python3
# R-08: every comment line the W73 diff added (the reviewer's
# logs/comments-w73-diff.txt) that is still in the tree, minus the `///` blocks
# that document an exported (`pub`) item, which `missing_docs` requires.
import re
import sys

import os
root = sys.argv[1] if len(sys.argv) > 1 else "."
here = os.path.dirname(os.path.abspath(__file__))
listing = open(f"{here}/logs/comments-w73-diff.txt").read().splitlines()
entries = []
for line in listing:
    if line.startswith("## "):
        continue
    if re.match(r"^[a-z]", line):
        path, _, rest = line.partition(":")
        _, _, text = rest.partition(": ")
        entries.append((path, text))


def indent(line):
    return len(line) - len(line.lstrip())


def item_required(lines, index):
    line = lines[index]
    depth = indent(line)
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


def block_targets_pub(lines, index):
    start = index
    while start > 0 and lines[start - 1].lstrip().startswith("///"):
        start -= 1
    end = index
    while end + 1 < len(lines) and lines[end + 1].lstrip().startswith("///"):
        end += 1
    return item_required(lines, end)


remaining = []
pub_kept = 0
missing = 0
cache = {}
for name, text in entries:
    path = f"{root}/{name}"
    if path not in cache:
        try:
            cache[path] = open(path).read().splitlines()
        except OSError:
            cache[path] = []
    lines = cache[path]
    hits = [i for i, l in enumerate(lines) if l.strip() == text.strip()]
    if not hits:
        missing += 1
        continue
    if all(block_targets_pub(lines, i) for i in hits):
        pub_kept += 1
        continue
    remaining.append(f"{name}: {text}")
print(f"listed={len(entries)} gone={missing} pub_kept={pub_kept} remaining={len(remaining)}")
for r in remaining:
    print("REMAINING", r)
sys.exit(1 if remaining else 0)
