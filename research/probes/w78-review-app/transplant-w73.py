#!/usr/bin/env python3
import re
import sys

head_root, base_root = sys.argv[1], sys.argv[2]

SELECTED = {
    "w60_tests": ["w73_cross_directory_backup_shaped_basename_is_held"],
    "w71_tests": [
        "w71_backup_predicate_holds_depth_increases_and_dir_named_after_the_basename",
        "w71_follow_move_dirty_doc_keeps_text_and_shows_changed_on_disk",
        "w71_single_file_rescan_reobserves_the_watched_file_and_follow_retargets_the_watch",
        "w71_dismiss_move_candidates_suppresses_the_prompt_until_the_file_reappears",
        "w71_keep_mine_dismisses_the_prompt",
    ],
    "w52_tests": [
        "w71_replay_of_missing_edited_doc_stays_deleted_until_follow",
        "w71_split_emission_dirty_doc_keeps_text_and_conflicts_at_the_followed_path",
    ],
}


def item(text, start):
    end = text.index("\n    }\n", start) + len("\n    }\n")
    return text[start:end]


def fn_text(text, name):
    m = re.search(r"\n    fn %s\(" % re.escape(name), text)
    assert m, name
    return item(text, m.start() + 1)


def test_text(text, name):
    m = re.search(r"\n    #\[test\]\n    fn %s\(" % re.escape(name), text)
    assert m, name
    return item(text, m.start() + 1)


head = open(f"{head_root}/crates/scode-app/src/poll.rs").read()


def module_text(name):
    start = head.index("\nmod %s {\n" % name) + 1
    end = head.index("\n}\n", start) + len("\n}\n")
    return head[start:end]


out = []
for mod, tests in SELECTED.items():
    text = module_text(mod)
    first_test = text.index("\n    #[test]")
    header = text[text.index("{") + 1 : text.index("\n    fn ")]
    helpers = re.findall(r"\n    fn (\w+)\(", text[:first_test])
    body = "\n\n".join(fn_text(text, h).rstrip() for h in helpers)
    cases = "\n\n".join(test_text(text, t).rstrip() for t in tests)
    out.append("\n\n#[cfg(test)]\nmod w74_transplant_%s {%s\n%s\n\n%s\n}\n" % (mod, header, body, cases))

base_file = f"{base_root}/crates/scode-app/src/poll.rs"
with open(base_file, "a") as f:
    f.write("".join(out))
print("transplanted:", {m: len(t) for m, t in SELECTED.items()})
