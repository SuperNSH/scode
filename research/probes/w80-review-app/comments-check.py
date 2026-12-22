#!/usr/bin/env python3
# W77 R-07: every comment line the W73 diff added (the reviewer's
# logs/comments-w73-diff.txt) that is still in the tree. A `///` block documents an
# item detected by `pub(\(\w+\))?`; `missing_docs` requires it only when the
# visibility is the bare `pub` (a `pub(crate)`/`pub(super)` item is not exported).
# Exit 1 while a listed line survives on a non-exported or private item.
import os
import re
import sys

root = sys.argv[1] if len(sys.argv) > 1 else "."
here = os.path.dirname(os.path.abspath(__file__))
listing = sys.argv[2] if len(sys.argv) > 2 else f"{here}/logs/comments-w73-diff.txt"
PUB_ITEM = re.compile(r"^\s*pub(\(\w+\))?\s")
RESTRICTED = re.compile(r"^\s*pub\((crate|super|in [^)]*)\)")
EXPORTED = re.compile(r"^\s*pub\s")
entries = []
for line in open(listing).read().splitlines():
    if line.startswith("## ") or not re.match(r"^[a-z]", line):
        continue
    path, _, rest = line.partition(":")
    _, _, text = rest.partition(": ")
    entries.append((path, text))


def indent(line):
    return len(line) - len(line.lstrip())


def target(lines, index):
    nxt = index + 1
    while nxt < len(lines) and (lines[nxt].lstrip().startswith("#[") or lines[nxt].strip() == ""):
        nxt += 1
    if nxt >= len(lines):
        return None, 0
    return lines[nxt], indent(lines[nxt])


def kind(lines, index):
    tgt, inner = target(lines, index)
    if tgt is not None and PUB_ITEM.match(tgt):
        return "pub_exported" if EXPORTED.match(tgt) else "pub_restricted"
    if tgt is not None:
        for back in range(index - 1, -1, -1):
            prev = lines[back]
            if prev.strip() and indent(prev) < inner:
                if EXPORTED.match(prev) and re.match(r"^\s*pub (enum|trait|struct|mod|fn|const|type|use|static)\b|^\s*pub\s*\{", prev):
                    return "pub_exported"
                if RESTRICTED.match(prev):
                    return "pub_restricted"
                return "private"
    return "private"


counts = {}
remaining = []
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
        counts["gone"] = counts.get("gone", 0) + 1
        continue
    kinds = []
    for i in hits:
        end = i
        while end + 1 < len(lines) and lines[end + 1].lstrip().startswith("///"):
            end += 1
        kinds.append(kind(lines, end))
    k = "pub_exported" if all(x == "pub_exported" for x in kinds) else ("pub_restricted" if all(x == "pub_restricted" for x in kinds) else "private_or_mixed")
    counts[k] = counts.get(k, 0) + 1
    if k != "pub_exported":
        first = hits[0] + 1
        remaining.append(f"{name}:{first}: [{k}] {text.strip()}")
print("listed=%d %s remaining=%d" % (len(entries), " ".join(f"{k}={v}" for k, v in sorted(counts.items())), len(remaining)))
for r in remaining:
    print("NOT_REQUIRED", r)
sys.exit(1 if remaining else 0)
