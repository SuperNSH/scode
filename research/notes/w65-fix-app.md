# W65 — `w65-fix-app`: identity-keyed pairing and holds, old-name-recreate retarget, no-guess single-file fallback

| | |
|---|---|
| Status | DONE — **4/4 addressed** (W64-01..04 fixed), 0 partial, 0 deferred, 0 reverted |
| Owner | w65-fix-app agent (orchestrator t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/briefs/W65-fix-app.md`, `research/notes/w64-review-app.md` (+ `research/probes/w64-review-app/`), `research/notes/w63-fix-app.md`, `docs/adr/0013-shared-editor-document.md`, base `31eaf78` |

## Method and red-first

Environment in every shell: `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w65-fix-app-target`, `PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH`; every cargo invocation waited until `MemAvailable >= 3 GiB` with no sibling cargo/rustc, used `CARGO_BUILD_JOBS=3`, one cargo at a time, no `/tmp`. No subagents.

Pre-fix reviewer probe on base `31eaf78`: `$CARGO_TARGET_DIR/release/w55-review-app-probe w64` = **32 PASS / 10 FAIL / 0 INFO**, exit 1, 15 s (`research/probes/w64-review-app/logs/w65-red-w64.txt`). Quoted reviewer failures:

- W64-01:
  - `FAIL w64-attack-multi-component-inserted-parent-backup-dir-dirtyfalse path=e/inner/sub~/f.txt followed_backup=true view=Clean dirty_out=false text="v1\n" backup="v1\n"`
  - `FAIL w64-attack-multi-component-inserted-parent-backup-dir-dirtytrue path=e/inner/sub~/f.txt followed_backup=true view=Clean dirty_out=true text="USER EDITS\n" backup="v1\n"`
- W64-02:
  - `FAIL w64-attack-backup-held-dir-then-unpaired-backup-dir-renamed-away-dirtyfalse path=e/f.txt followed_backup=true view=Clean dirty_out=false text="v1\n" backup="v1\n" held=[]`
  - `FAIL w64-attack-backup-held-file-then-unpaired-backup-file-renamed-away-dirtyfalse path=other/f.txt followed_backup=true view=Clean dirty_out=false text="v1\n" backup="v1\n" held=[]`
  - `FAIL w64-attack-backup-held-dir-then-late-pair-scans-backup-dirtyfalse path=e/f.txt followed_backup=true view=Clean dirty_out=false text="v1\n" held=[]`
- W64-03:
  - `FAIL w64-watch-old-name-recreate-with-atomic-replace-dot only=Some("a.txt") events=[Batch([FsEvent { kind: Created, path: ".../a.txt", old_path: None }])]`
  - `FAIL w64-watch-old-name-recreate-with-atomic-replace-plain only=Some("a.txt") events=[Batch([FsEvent { kind: Created, path: ".../a.txt", old_path: None }])]`
  - `FAIL w64-detached-ro-old-name-recreate-with-atomic-replace-follows-moved-file path="watched.txt" view=Clean text="old-recreated\n" events=[Reloaded(rev=Revision(1))]`
- W64-04:
  - `FAIL w64-watch-rename-delete-then-unrelated-sibling-overwrite-no-guess only=Some("c.txt") events=[Batch([FsEvent { kind: Renamed, path: ".../c.txt", old_path: Some(".../a.txt") }, FsEvent { kind: Modified, path: ".../c.txt", old_path: None }])]`
  - `FAIL w64-detached-ro-rename-delete-unrelated-sibling-overwrite-no-repath path="sibling.txt" view=Clean text="sib2\n" sibling="sib2\n" events=[FileChanged(sibling.txt), Reloaded(rev=Revision(1))]`

Design directive (identity over heuristics): a document moves only on content-hash (+ length and file identity where available) evidence tied to its last known disk content; backup-shaped names decide only the negative; absent or ambiguous evidence leaves the doc `DeletedOnDisk` and emits `RescanNeeded`, never a guessed re-path.

## Rows

| id | fix (final tree) | regression tests |
|---|---|---|
| W64-01 | `crates/scode-app/src/poll.rs`: `is_backup_destination` compares destination parent components **as a set relative to the common ancestor**: any destination component below the common ancestor that is not present in the source and matches `backup_name_matches` against any source component holds `DeletedOnDisk`, independent of depth/alignment. The basename check stays same-parent only (W58-02 cross-directory basename/destination-not-derived controls). | `poll.rs` `w64_tests::w64_01_inserted_parent_backup_component_holds_clean_and_dirty`; reviewer `w64` outer+inner and inserted-parent probes |
| W64-02 | `crates/scode-app/src/state.rs`, `poll.rs`, `project.rs`: `ContentIdentity { hash, len }` and `DocEntry` `held_backup_contents` / `held_backup_source_removal`; `remember_backup_hold` records both the backup path and the backup bytes' content identity; `held_backup_blocks` rejects any candidate whose content identity matches a held backup wherever it lives (plus path relations), with the sole source-move exception requiring `held_backup_source_removal`, matching disk hash, and positive stored file identity. Holds clear through `clear_held_backups` on explicit source reappearance, save, KeepMine, reload/reopen, or genuine re-path. Unpaired/late-pair/ambiguous proposals leave docs `DeletedOnDisk` and emit `RescanNeeded` via `unresolved_move_without_pair` and `find_late_pair`. | `poll.rs` `w64_tests::w64_02_content_identity_hold_blocks_moved_backups_clean_and_dirty`, `w64_02_held_doc_genuine_unpaired_rename_still_follows`, `w64_identity_requires_evidence_and_rescans_when_absent_or_ambiguous`; reviewer `w64` hold/unpaired/late-pair/clear-matrix/genuine-rename probes |
| W64-03 | `crates/scode-workspace/src/watch.rs`: `ContentStamp { hash, len }` tracks `only_content` (initialized on watch creation, updated on `set_only` and after each batch); when the watched path exists again with a content identity differing from the last-known and the only path events are old-name `Created` noise, the watcher retargets only to the unique overwrite-shaped same-parent candidate with no disappeared sibling and reports its write; when competing existing same-parent candidate events exist but cannot be uniquely evidenced it emits `RescanNeeded` instead of reloading the recreated old name. Old-name noise is dropped; genuine rename chains and W62-04 stay intact. | `watch.rs` `w64_03_old_name_recreate_with_atomic_replace_retargets_and_reports_write`, `w64_03_old_name_recreate_with_ambiguous_overwrite_rescans`; `crates/scode-app/tests/w64_fix_app.rs::w64_03_detached_ro_old_name_recreate_with_atomic_replace_follows_moved_file`; reviewer `w64` watch/app probes |
| W64-04 | `crates/scode-workspace/src/watch.rs`: `overwrite_candidate` admits only a unique existing same-parent non-ignored candidate named by both `Removed` and `Created/Modified`; `has_disappeared_sibling` rejects when another same-parent path vanished in the batch; a candidate named by `Modified` must also match the last-known `ContentStamp`; the fallback runs only when no event names the watched path; otherwise `RescanNeeded` (never a guessed retarget). W62-03 created-only/ambiguity and W61/W60 atomic-overwrite controls stay green. | `watch.rs` `w64_04_fallback_rejects_unrelated_sibling_overwrite_after_rename_delete`; `crates/scode-app/tests/w64_fix_app.rs::w64_04_detached_ro_rename_delete_unrelated_sibling_overwrite_no_repath`; reviewer `w64` watch/app probes |

## Verification

| Check | Result |
|---|---|
| Reviewer `w64` group, final tree | **42 PASS / 0 FAIL / 0 INFO**, exit 0, 15 s (`logs/w65-probe-w64.txt`) |
| Reviewer main probe | **64 PASS / 0 FAIL / 8 INFO**, exit 0, 72 s (`logs/w65-probe-main.txt`) |
| Reviewer `w58` group | **29 PASS / 0 FAIL**, exit 0, 43 s (`logs/w65-probe-w58.txt`) |
| Reviewer `w60` group | **48 PASS / 0 FAIL / 6 INFO**, exit 0, 20 s (`logs/w65-probe-w60.txt`) |
| Reviewer `w62` group + diag | **37 PASS / 0 FAIL**, exit 0, 36 s; diag 0 FAIL, 9 INFO, exit 0, 15 s (`logs/w65-probe-w62.txt`, `logs/w65-probe-w62diag.txt`) |
| W53 closure + `prepfalse-rename`/`prepnull-rename` | **63 PASS / 0 FAIL / 17 INFO**, exit 0, 107 s; both prep modes exit 0 (`logs/w65-closure-w53-*.txt`) |
| W48 closure + `prepfalse-rename` | **91 PASS / 0 FAIL / 1 INFO**, exit 0; prep exit 0 (`logs/w65-closure-w48-*.txt`) |
| `cargo test --workspace --no-fail-fast --offline` | **931 passed / 0 failed / 6 ignored**, exit 0 (62 test binaries) = HEAD baseline `31eaf78` **922 passed / 6 ignored** + 9 new tests (4 poll + 3 watch + 2 integration), 0 failed (`logs/w65-workspace.txt`) |
| Touched crates `cargo test -p scode-app -p scode-index -p scode-workspace -p scode-lsp --tests --offline -- --ignored` | **5 passed / 0 failed**, exit 0 (`logs/w65-ignored.txt`) |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | exit 0, 0 warnings (`logs/w65-clippy.txt`) |
| `cargo fmt --all -- --check` | exit 0 (`logs/w65-fmt.txt`) |
| Operation-model fuzz (release built from final tree, seed 20261215, `SCRATCH=$HOME/cache/w64-review-app-fuzz-work`) | canonical **17 trials / 578 ops / 0 violations / 165.3 s** (`logs/w65-fuzz-canonical.txt`); extended **13 trials / 442 ops / 0 violations / 127.3 s (>= 120 s)** (`logs/w65-fuzz-extended.txt`); both exit 0; per-op counts identical to W64 (`logs/fuzz-canonical.txt`) |
| TLC, `specs/tla/run.sh`, `TLA2TOOLS_JAR=/home/thragg/nsh/scode/specs/tla/tla2tools.jar` | **5/5 green**: DocSync 363/114, ExtRpc 848/227, LspSync 13701/2461, SaveWatch 6564/1202, SearchCancel 126/28 states generated/distinct; exit 0 (`logs/w65-tlc.txt`) |

## Files changed

| File | Change |
|---|---|
| `crates/scode-app/src/poll.rs` | W64-01 set-relative backup predicate; W64-02 content-identity holds, evidence-gated pairing, `RescanNeeded` on absent/ambiguous moves; `w64_tests` 4 regression tests |
| `crates/scode-app/src/state.rs` | `ContentIdentity`, `DocEntry::held_backup_contents`/`held_backup_source_removal`, `clear_held_backups` |
| `crates/scode-app/src/project.rs` | initialize hold fields; clear holds on save and KeepMine |
| `crates/scode-workspace/src/watch.rs` | W64-03 content-stamped old-name-recreate retarget/rescan; W64-04 overwrite-evidence + disappeared-sibling + content-stamp fallback; 3 unit regression tests |
| `crates/scode-app/tests/w64_fix_app.rs` | detached RO old-name-recreate and sibling-overwrite integration tests |
| `research/probes/w64-review-app/logs/w65-*` | red-first, final probe groups + closure, fuzz, TLC, clippy, fmt, workspace, ignored logs |
| `research/notes/w65-fix-app.md` | this note |