#!/usr/bin/env python3
# Appends the fix tree's `w81_tests` module (project.rs) to the base file as `w81_transplant`,
# so the new regression tests run red on the pre-fix code. The fix tree's mock server
# (crates/scode-lsp/src/mock_server.rs: test support, the SCODE_MOCK_WILLRENAME_MS delay before
# the willRenameFiles reply) is copied over the base's so the slow-willRename tests have their
# harness; the app code under test stays the base's.
import shutil
import sys

head_root, base_root = sys.argv[1], sys.argv[2]


def module_text(text, name):
    start = text.index("\nmod %s {\n" % name) + 1
    end = text.index("\n}\n", start) + len("\n}\n")
    return text[start:end]


rel = "crates/scode-app/src/project.rs"
head = open(f"{head_root}/{rel}").read()
base_path = f"{base_root}/{rel}"
with open(base_path, "a") as f:
    text = module_text(head, "w81_tests").replace("mod w81_tests {", "mod w81_transplant {", 1)
    f.write("\n\n#[cfg(test)]\n" + text + "\n")
    print("transplanted", rel, "w81_tests -> w81_transplant")
mock = "crates/scode-lsp/src/mock_server.rs"
shutil.copyfile(f"{head_root}/{mock}", f"{base_root}/{mock}")
print("copied", mock, "(the fix tree's mock server)")
