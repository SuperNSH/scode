#!/usr/bin/env python3
# Appends the fix tree's `w79_tests` and `w79b_tests` modules (poll.rs) to the base
# file as `w79_transplant` / `w79b_transplant`, so the new and changed regression
# tests run red on the pre-fix code.
import sys

head_root, base_root = sys.argv[1], sys.argv[2]


def module_text(text, name):
    start = text.index("\nmod %s {\n" % name) + 1
    end = text.index("\n}\n", start) + len("\n}\n")
    return text[start:end]


rel = "crates/scode-app/src/poll.rs"
head = open(f"{head_root}/{rel}").read()
base_path = f"{base_root}/{rel}"
with open(base_path, "a") as f:
    for name in ("w79_tests", "w79b_tests"):
        text = module_text(head, name).replace("mod %s {" % name, "mod %s_transplant" % name.removesuffix("_tests") + " {", 1)
        f.write("\n\n#[cfg(test)]\n" + text + "\n")
        print("transplanted", rel, name, "-> %s_transplant" % name.removesuffix("_tests"))
