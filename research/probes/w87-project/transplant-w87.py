#!/usr/bin/env python3
# Appends the fix tree's `w87_tests` module (project.rs) to the base file as `w87_transplant`
# (the reviewers' transplant rule of W77..W86); the app code under test stays the base's.
# Usage: transplant-w87.py <fix-root> <base-root>
import sys

fix_root, base_root = sys.argv[1], sys.argv[2]


def module_text(text, name):
    start = text.index("\nmod %s {\n" % name) + 1
    end = text.index("\n}\n", start) + len("\n}\n")
    return text[start:end]


for rel in ("crates/scode-app/src/project.rs",):
    head = open(f"{fix_root}/{rel}").read()
    if "\nmod w87_tests {\n" not in head:
        print("no w87_tests in", rel)
        continue
    base = open(f"{base_root}/{rel}").read()
    if "\nmod w87_transplant {\n" in base:
        print("already transplanted", rel)
        continue
    with open(f"{base_root}/{rel}", "a") as f:
        f.write("\n\n#[cfg(test)]\n" + module_text(head, "w87_tests").replace("mod w87_tests {", "mod w87_transplant {", 1) + "\n")
    print("transplanted", rel, "w87_tests -> w87_transplant")
