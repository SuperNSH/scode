#!/usr/bin/env python3
"""Red proof helper: appends HEAD's transplantable W71 regression tests (those
that need no W71-only API) to the base worktree's poll.rs / watch.rs as a
`w72_transplant` test module, adapting the two base-only differences:
`process_fs_event` takes the W52 batch id (`None`) and `AppEvent::MoveCandidates`
does not exist (the `offered` shim always yields no candidates)."""
import re
import sys

head_root, base_root = sys.argv[1], sys.argv[2]


def fn_text(text, name):
    m = re.search(r"\n    fn %s\(" % re.escape(name), text)
    assert m, name
    start = m.end()
    while text[start] != "{":
        start += 1
    depth, i = 1, start + 1
    while depth and i < len(text):
        if text[i] == "{":
            depth += 1
        elif text[i] == "}":
            depth -= 1
        i += 1
    return text[m.start() + 1 : i]


def test_text(text, name):
    m = re.search(r"\n    #\[test\]\n    fn %s\(" % re.escape(name), text)
    assert m, name
    start = m.end()
    while text[start] != "{":
        start += 1
    depth, i = 1, start + 1
    while depth and i < len(text):
        if text[i] == "{":
            depth += 1
        elif text[i] == "}":
            depth -= 1
        i += 1
    return text[m.start() + 1 : i]


# ---- poll.rs -------------------------------------------------------------
head = open(f"{head_root}/crates/scode-app/src/poll.rs").read()
h0 = head.index("mod w71_tests {")
hmod = head[h0:]
helper_names = ["fixture", "inject", "offered", "write"]
helpers = [fn_text(hmod, n) for n in helper_names]
helpers = [h.replace("super::w26_tests::settle_installer(&app, project);", "let _ = app.poll_events(std::time::Duration::from_millis(250));") for h in helpers]
helpers = [h.replace("process_fs_event(&mut state, project, kind, path, old, &mut out);", "process_fs_event(&mut state, project, kind, path, old, None, &mut out);") for h in helpers]
offered = """    #[derive(Debug)]
    struct MoveCandidate {
        path: std::path::PathBuf,
    }
    fn offered(_out: &[AppEvent], _doc: DocHandle) -> Vec<MoveCandidate> {
        Vec::new()
    }"""
helpers = [offered if h.lstrip().startswith("fn offered(") else h for h in helpers]
app_tests = [
    "w71_explicit_rename_with_changed_content_is_never_stale_clean",
    "w71_backup_predicate_holds_depth_increases_and_dir_named_after_the_basename",
    "w71_unexplained_removal_stays_deleted_and_rescans",
    "w71_recreated_identical_sibling_is_a_candidate_never_followed",
    "w71_same_batch_removed_created_does_not_follow_a_dirty_doc_either",
    "w71_source_reappearance_reload_and_keepmine_recover_after_backup_rename",
]
module = "\n\n#[cfg(test)]\nmod w72_transplant {\n    use super::*;\n    use crate::types::ConflictResolution;\n    use crate::{App, AppConfig, TrustDecision};\n    use scode_proto::ErrorCode;\n    use std::path::PathBuf;\n\n"
module += "\n\n".join(helpers) + "\n\n"
module += """    fn inject_batch(
        app: &App,
        project: ProjectHandle,
        kind: FsEventKind,
        path: &Path,
        old: Option<&Path>,
    ) -> Vec<AppEvent> {
        inject(app, project, kind, path, old)
    }

"""
module += "\n\n".join(test_text(head, t) for t in app_tests) + "\n}\n"
with open(f"{base_root}/crates/scode-app/src/poll.rs", "a") as f:
    f.write(module)
print("poll.rs transplant:", len(app_tests), "tests")

# ---- watch.rs ------------------------------------------------------------
head = open(f"{head_root}/crates/scode-workspace/src/watch.rs").read()
h0 = head.index("\n#[cfg(test)]\nmod tests {")
hmod = head[h0:]
ws_tests = [
    "w71_single_file_rename_and_atomic_replace_in_one_window_is_a_rescan_not_a_guess",
    "w71_single_file_old_name_recreate_after_replace_reports_the_watched_path_only",
    "w71_single_file_never_retargets_without_an_explicit_rename",
    "w71_single_file_old_name_recreate_without_rename_event_reports_the_watched_path",
    "w71_single_file_chain_ending_in_removal_stays_on_the_watched_path",
    "w71_single_file_rename_reports_pre_rename_writes_and_in_batch_replaces",
]
module = "\n\n#[cfg(test)]\nmod w72_transplant {\n    use super::*;\n    use crate::test_support::TestDir;\n    use std::time::Instant;\n\n"
module += fn_text(hmod, "p") + "\n\n"
module += "\n\n".join(test_text(head, t) for t in ws_tests) + "\n}\n"
with open(f"{base_root}/crates/scode-workspace/src/watch.rs", "a") as f:
    f.write(module)
print("watch.rs transplant:", len(ws_tests), "tests")
