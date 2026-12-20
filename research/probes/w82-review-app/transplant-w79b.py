#!/usr/bin/env python3
# Appends the HEAD tree's `w79_tests` and `w79b_tests` modules (poll.rs) to the base file as
# `w79b_transplant` (the fix's units) and `w79_transplant` (the deterministic property test with the
# pinned case), and copies the pinned regression file the property test replays first.
import shutil
import sys

head_root, base_root = sys.argv[1], sys.argv[2]


def module_text(text, name):
    start = text.index("\nmod %s {\n" % name) + 1
    end = text.index("\n}\n", start) + len("\n}\n")
    return text[start:end]


rel = "crates/scode-app/src/poll.rs"
head = open(f"{head_root}/{rel}").read()
with open(f"{base_root}/{rel}", "a") as f:
    for name, renamed in (("w79b_tests", "w79b_transplant"), ("w79_tests", "w79_transplant")):
        f.write("\n\n#[cfg(test)]\n" + module_text(head, name).replace("mod %s {" % name, "mod %s {" % renamed, 1) + "\n")
        print("transplanted", rel, name, "->", renamed)
pinned = "crates/scode-app/proptest-regressions/poll.txt"
import os
os.makedirs(os.path.dirname(f"{base_root}/{pinned}"), exist_ok=True)
shutil.copyfile(f"{head_root}/{pinned}", f"{base_root}/{pinned}")
print("copied", pinned)
