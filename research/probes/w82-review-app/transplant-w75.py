#!/usr/bin/env python3
# Appends the fix tree's poll.rs `w75_tests` module to the base poll.rs (as
# `w75_transplant`) and replaces the base's cookie-pairing unit test with the
# fix tree's version, so both run red on the pre-fix code.
import re
import sys

head_root, base_root = sys.argv[1], sys.argv[2]


def module_text(text, name):
    start = text.index("\nmod %s {\n" % name) + 1
    end = text.index("\n}\n", start) + len("\n}\n")
    return text[start:end]


def test_text(text, name):
    m = re.search(r"\n    #\[test\]\n    fn %s\(" % re.escape(name), text)
    assert m, name
    start = m.start() + 1
    end = text.index("\n    }\n", start) + len("\n    }\n")
    return text[start:end]


head_poll = open(f"{head_root}/crates/scode-app/src/poll.rs").read()
base_poll = f"{base_root}/crates/scode-app/src/poll.rs"
with open(base_poll, "a") as f:
    f.write("\n\n#[cfg(test)]\n" + module_text(head_poll, "w75_tests").replace("mod w75_tests {", "mod w75_transplant {", 1) + "\n")
print("transplanted poll.rs w75_tests -> w75_transplant")

head_watch = open(f"{head_root}/crates/scode-workspace/src/watch.rs").read()
base_watch_path = f"{base_root}/crates/scode-workspace/src/watch.rs"
base_watch = open(base_watch_path).read()
name = "w73_translate_pairs_unpaired_halves_by_kernel_cookie_only"
old = test_text(base_watch, name)
new = test_text(head_watch, name)
assert base_watch.count(old) == 1
open(base_watch_path, "w").write(base_watch.replace(old, new))
print("transplanted watch.rs", name)
