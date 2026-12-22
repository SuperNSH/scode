#!/usr/bin/env python3
# Appends the fix tree's `w77_tests` modules (poll.rs, save.rs) to the base files as
# `w77_transplant`, so the new regression tests run red on the pre-fix code.
import sys

head_root, base_root = sys.argv[1], sys.argv[2]


def module_text(text, name):
    start = text.index("\nmod %s {\n" % name) + 1
    end = text.index("\n}\n", start) + len("\n}\n")
    return text[start:end]


for rel, name in [("crates/scode-app/src/poll.rs", "w77_tests"), ("crates/scode-workspace/src/save.rs", "w77_tests")]:
    head = open(f"{head_root}/{rel}").read()
    base_path = f"{base_root}/{rel}"
    with open(base_path, "a") as f:
        f.write("\n\n#[cfg(test)]\n" + module_text(head, name).replace("mod %s {" % name, "mod w77_transplant {", 1) + "\n")
    print("transplanted", rel, name, "-> w77_transplant")
