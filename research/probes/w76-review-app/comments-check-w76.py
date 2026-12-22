#!/usr/bin/env python3
import os
import re
import sys

root = sys.argv[1] if len(sys.argv) > 1 else "."
listing = open(sys.argv[2]).read().splitlines()
entries = []
for line in listing:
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
    line = lines[index]
    tgt, inner = target(lines, index)
    if tgt is not None:
        if re.match(r"^\s*pub(\(|\s)", tgt):
            return "pub_crate" if re.match(r"^\s*pub\((crate|super|in [^)]*)\)", tgt) else "pub_exported"
        for back in range(index - 1, -1, -1):
            prev = lines[back]
            if prev.strip() and indent(prev) < inner:
                if re.match(r"^\s*pub (enum|trait)\b", prev):
                    return "pub_exported"
                if re.match(r"^\s*pub\((crate|super)", prev):
                    return "pub_crate"
                if re.match(r"^\s*pub(\s)", prev) and prev.rstrip().endswith("{"):
                    return "pub_exported"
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
    k = "pub_exported" if all(x == "pub_exported" for x in kinds) else ("pub_crate" if all(x == "pub_crate" for x in kinds) else "private_or_mixed")
    counts[k] = counts.get(k, 0) + 1
    if k != "pub_exported":
        first = hits[0] + 1
        remaining.append(f"{name}:{first}: [{k}] {text.strip()}")
print("listed=%d %s" % (len(entries), " ".join(f"{k}={v}" for k, v in sorted(counts.items()))))
for r in remaining:
    print("NOT_REQUIRED", r)
