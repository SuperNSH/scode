#!/usr/bin/env python3
# Appends the fix tree's `w83_tests` modules (poll.rs and project.rs) to the base files as
# `w83_transplant`; the app code under test stays the base's.
import sys

head_root, base_root = sys.argv[1], sys.argv[2]


def module_text(text, name):
    start = text.index("\nmod %s {\n" % name) + 1
    end = text.index("\n}\n", start) + len("\n}\n")
    return text[start:end]


for rel in ("crates/scode-app/src/poll.rs", "crates/scode-app/src/project.rs"):
    head = open(f"{head_root}/{rel}").read()
    if "\nmod w83_tests {\n" not in head:
        print("no w83_tests in", rel)
        continue
    with open(f"{base_root}/{rel}", "a") as f:
        f.write("\n\n#[cfg(test)]\n" + module_text(head, "w83_tests").replace("mod w83_tests {", "mod w83_transplant {", 1) + "\n")
    print("transplanted", rel, "w83_tests -> w83_transplant")
