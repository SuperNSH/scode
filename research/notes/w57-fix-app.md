# W57 — `w57-fix-app`: the W55 app findings (backup-rename save, SaveAll dirty close, RO watch re-target/ignore, shared pending refusal)

| | |
|---|---|
| Status | DONE — 5/5 fixed, 0 partial, 0 deferred, 0 reverted |
| Owner | w57-fix-app agent (orchestrator t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/briefs/W57-fix-app.md`, `research/notes/w55-review-app.md` (+ `research/probes/w55-review-app/`), `research/notes/w52-fix-pairing.md`, `research/notes/w54-fix-app.md`, `docs/adr/0013-shared-editor-document.md`, base `81bc1f8` |

## Method and red-first

Pre-fix probe built from `research/probes/w55-review-app/seam` copied from `crates/scode-app/src` at `81bc1f8` (crates identical to the W55 audit) and the pre-fix `crates/scode-workspace`; full run **54 PASS / 10 FAIL / 8 INFO** (`$HOME/cache/w57-logs/probe-prefix-red.txt`). The rows were then fixed in order W55-01 → W55-05, each with crate regression tests, and the reviewer probe rebuilt against the final tree.

Quoted pre-fix failures (the reviewer's exact lines):

- W55-01 clean seam: `FAIL attack-missed-external-editor-backup-rename-then-rewrite-keeps-the-document-on-the-real-file doc_path=.../a.txt~ text="v1\n" view=Clean dirty=false real_file="v2\n" backup="v1\n" events=[FileChanged(a.txt~), FileChanged(a.txt), FileChanged(a.txt)]`; after-save: `FAIL attack-missed-after-the-backup-shape-a-save-writes-the-real-file saved_to=Ok(".../a.txt~") real="v2\n" backup="v1\n"`; dirty: `FAIL attack-missed-dirty-document-external-editor-backup-rename-then-rewrite-surfaces-the-conflict-and-saves-the-real-file doc_path=.../a.txt~ view=Clean dirty=true saved_to=Ok(".../a.txt~") real_file="EXTERNAL v2\n" backup="USER EDITS\n" events=[FileChanged(a.txt~), FileChanged(a.txt), FileChanged(a.txt)]`; real watcher: `FAIL attack-missed-real-watcher-external-editor-backup-rename-then-rewrite-keeps-the-document-on-the-real-file doc_path=.../b.txt~ text="v1\n" view=Clean real_file="v2\n" backup="v1\n" events=[FileChanged(b.txt~), FileChanged(b.txt)]`.
- W55-02: `FAIL attack-missed-close-document-saveall-keystroke-during-the-write-is-not-discarded fired=1 closed=Ok(()) doc_gone=true disk="TYPED base\n" editor="TYPED base\nX"`; `FAIL attack-missed-close-project-saveall-... fired=1 report=Ok((true, 1, 0)) doc_gone=true disk="TYPED base\n" editor="TYPED base\nX"`; `FAIL attack-missed-delete-file-saveall-... fired=1 deleted=Ok(()) doc_gone=true file_exists=false editor="TYPED base\nX"`; save_all INFO pre-fix: `report=Ok((1, 0)) dirty_after=true editor="TYPED base\nX" disk="TYPED base\n"`.
- W55-03: `FAIL attack-w54-02-detached-ro-same-directory-rename-keeps-the-renamed-file-watched path_after_rename=watched2.txt only_after=Some(Some(".../watched.txt")) text_after_later_write="v4\n" view=Some(Clean) rename_events=[FileChanged(watched2.txt)] later_events=[]`.
- W55-04: `FAIL attack-w54-02-detached-ro-file-under-an-ignored-path-component-is-still-watched installed=true text="v1\n" disk="v2\n" events=[]`.
- W55-05: `FAIL attack-missed-shared-save-keystroke-between-the-drain-and-the-pending-guard fired=1 refused=Some("editor value is ahead of the mirror (pending); drain via document_edited before saving") disk_after_refusal="base\n" dirty=true retry_save=Ok(12) disk_after_retry="TYPED base\nX"`.

Probe-side expectation correction (documented like the W54 corrections): the original W55-01 dirty assertion required `info.conflict == ChangedOnDisk && save_document == Ok(path) && disk == "USER EDITS\n"`, which contradicts SaveWatch `NoUnconsentedOverwrite` / the W53-05 contract (`DocFileState::save` refuses while a conflict is visible; KeepMine is required). The corrected assertion is `ChangedOnDisk && save_document == Err(Conflict) && resolve KeepMine && save == Ok(path) && disk == "USER EDITS\n" && backup == "v1\n"`. All other assertions are unchanged.

## Rows

| id | fix (final tree) | regression tests |
|---|---|---|
| W55-01 | `crates/scode-app/src/poll.rs`: in the `Renamed` arm a doc at the source whose destination is backup-shaped (`is_backup_destination`: same parent; `a~`, `.a.swp`/`.swo`/`.swx`, `#a#`, `a.orig`, `a.bak`, Emacs `.~N~`, and timestamped variants: separator + a suffix of ≥6 digits over `0-9 - _ . : T Z +`, or marker + timestamp in either order) is kept at the source when content identity matches (destination bytes hash == doc `disk_hash`, positive dev/ino identity, source already observed with the doc hash, or a same-batch Created/Modified/Renamed at the source). Source present → `doc_content_observed(source)` (clean reload / dirty `ChangedOnDisk`); source still absent → doc stays at the source marked `DeletedOnDisk`, so a following-batch `Created(source)` reloads/conflicts at the source. Non-backup renames and W52/W20 pairing helpers are untouched. The 4 reviewer probes (clean seam, after-save, dirty seam, real watcher) pass; dirty requires KeepMine then saves the source and leaves the backup untouched | `poll.rs` `w57_tests`: 5 tests (9 predicate variants, following batch clean, dirty seam + KeepMine, dirty following batch, non-backup control); `tests/w57_fix_app.rs`: 2 real-watcher tests |
| W55-02 | `crates/scode-app/src/project.rs`: `retry_still_dirty_for_close_locked` re-runs `save_locked` once (capturing the keystroke) and then returns `E_CONFLICT` naming the document path. `close_document`, `close_project` (save pass over dirty docs, then re-check every project doc) and `delete_file` (pre-save pass + verification before any close/remove) refuse and leave the doc/project/file intact when a write left the doc dirty; `Discard`/normal clean paths unchanged. `save_all` re-checks each save, retries once, reports a still-dirty doc under `failed` instead of `saved` | `tests/w57_fix_app.rs`: 4 tests (close_document, close_project, delete_file refusal + doc/file kept and disk has the keystroke; save_all saves the keystroke clean) |
| W55-03 | `crates/scode-workspace/src/watch.rs`: `Watcher::set_only`; `crates/scode-app/src/poll.rs` `repath_doc` retargets a single-file watcher's `only` filter to the new path and updates `detached_file` for detached projects. Subsequent writes to the renamed file are observed | `watch.rs`: `single_file_watcher_set_only_follows_a_rename`; `tests/w57_fix_app.rs`: `w55_03_detached_ro_rename_within_directory_keeps_watch_on_new_path` |
| W55-04 | `crates/scode-workspace/src/watch.rs`: `new_single_file` sets `IgnoreSet::empty()`, so the single-file watch bypasses default and user ignore names; an explicitly opened file is never ignored | `watch.rs`: `single_file_watcher_under_default_ignored_component_reports_changes`; `tests/w57_fix_app.rs`: `w55_04_detached_ro_under_default_ignored_component_is_watched` |
| W55-05 | `crates/scode-app/src/project.rs` `save_locked`: snapshot is taken before the shared pending guard; shared documents are not refused (headless refusal text kept), and when the source advanced at the guard the pending batch is drained after the write while `mark_saved_current(rev)` leaves the keystroke dirty (W53-01/W54 one-snapshot rule) | `tests/w57_fix_app.rs`: `w55_05_shared_save_keystroke_at_pending_guard_is_not_refused` |

## Verification

| Check | Result |
|---|---|
| Reviewer probe, pre-fix seam/worktree at `81bc1f8` | **54 PASS / 10 FAIL / 8 INFO** (all ten source rows red; `research/probes/w55-review-app/logs/probe-w57-prefix-red.txt`, 74 s) |
| Reviewer probe rebuilt against final tree, full run | **64 PASS / 0 FAIL / 8 INFO**, exit 0 (`logs/probe-w57-final.txt`, 73 s); dirty backup probe now `save_before_keep=Err(Conflict) kept=true saved_to=Ok(.../a.txt) real_file="USER EDITS\n" backup="v1\n" events=[Conflict(ChangedOnDisk)]`; save_all INFO `report=Ok((1, 0)) dirty_after=false editor="TYPED base\nX" disk="TYPED base\nX"` |
| `cargo test --offline -p scode-app -p scode-index -p scode-workspace -p scode-lsp --all-targets` | **509 passed / 0 failed / 5 ignored** (exit 0; includes the 5 `poll.rs` `w57_tests`, 9 `w57_fix_app.rs` integration tests, 3 new `watch.rs` tests) |
| same `--tests -- --ignored` | **5 passed / 0 failed** (app real rust-analyzer, w32 100k root list, index TTL/RSS, lsp real server; exit 0) |
| `cargo test --offline -p scode-app --test w43_shared_doc conformance_fake_passes -- --nocapture` | **1 passed / 0 failed** (document-source conformance suite, exit 0) |
| Operation-model fuzz (`w55-fuzz` release built from this tree, seed 20261215, `SCRATCH=$HOME/cache/w57-fuzz-work`) | canonical trials 0–16 **17 trials / 578 ops / 0 violations / 165.8 s**; extended trials 17–29 **13 trials / 442 ops / 0 violations / 127.5 s (≥ 120 s)**; per-op counts identical to W51–W55 (`logs/fuzz-w57-{canonical,extended}.txt`) |
| `cargo clippy --offline --workspace --all-targets -- -D warnings` | exit 0, 0 warnings |
| `cargo fmt --all -- --check` | exit 0 (re-run after last code edit; probe files also rustfmt-checked) |
| `cargo test --offline --workspace --no-fail-fast` | **895 passed / 0 failed / 6 ignored**, exit 0 = HEAD 878 + 17 new (5 poll + 3 watch + 9 integration), final code |

## Files changed

| File | Change |
|---|---|
| `crates/scode-app/src/poll.rs` | W55-01 backup predicate + Renamed arm; W55-03 `repath_doc` `set_only`; `w57_tests` 5 tests |
| `crates/scode-app/src/project.rs` | W55-02 close/save_all policy; W55-05 shared pending guard |
| `crates/scode-app/tests/w57_fix_app.rs` | 9 integration tests |
| `crates/scode-workspace/src/watch.rs` | `set_only`, `IgnoreSet::empty()` for single-file watchers, 3 unit tests |
| `research/probes/w55-review-app/probe/src/missed.rs`, `README.md` | W55-01 dirty expectation corrected for SaveWatch/KeepMine; README note |
| `research/probes/w55-review-app/logs/probe-w57-{prefix-red,final}.txt`, `fuzz-w57-{canonical,extended}.txt` | pre-fix red / final green probe and fuzz evidence logs |
