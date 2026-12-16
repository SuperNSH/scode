# W63 — `w63-fix-app`: per-component backup predicate, remembered holds, evidence-gated single-file fallback, no spurious old-name-recreate event

| | |
|---|---|
| Status | DONE — **4/4 addressed** (W62-01..04 fixed), 0 partial, 0 deferred, 0 reverted |
| Owner | w63-fix-app agent (orchestrator t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/briefs/W63-fix-app.md`, `research/notes/w62-review-app.md` (+ `research/probes/w62-review-app/`), `research/notes/w61-fix-app.md`, `docs/adr/0013-shared-editor-document.md`, base `42ff569` |

## Method and red-first

Environment in every shell: `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w63-fix-app-target`, `PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH`; every cargo invocation waited until `MemAvailable >= 3 GiB` with no sibling cargo/rustc, used `CARGO_BUILD_JOBS=3`, one cargo at a time, no `/tmp`. No subagents.

Pre-fix reviewer probe rebuilt from the unmodified worktree at `42ff569`: `$CARGO_TARGET_DIR/release/w55-review-app-probe w62` = **30 PASS / 7 FAIL / 0 INFO**, exit 1, 36 s (`research/probes/w62-review-app/logs/w63-red-probe-w62.txt`). Quoted reviewer failures:

- W62-01:
  - `FAIL w62-attack-multi-component-backup-shaped-ancestor-after-outer-move-dirtyfalse path=e/sub~/f.txt (followed_to_backup=true) view=Clean dirty=false text="v1\n"`
  - `FAIL w62-attack-multi-component-backup-shaped-ancestor-after-outer-move-dirtytrue path=e/sub~/f.txt (followed_to_backup=true) view=Clean dirty=true text="USER EDITS 0\n"`
- W62-02:
  - `FAIL w62-attack-backup-held-dir-then-backup-dir-renamed-away-dirtyfalse mid_ok=true path=e/f.txt followed_backup=true view=Clean dirty=false text="v1\n" backup="v1\n"`
  - `FAIL w62-attack-backup-held-file-then-backup-file-renamed-away-dirtyfalse mid_ok=true path=other/f.txt followed_backup=true view=Clean dirty=false text="v1\n" backup="v1\n"`
- W62-03:
  - `FAIL w62-single-file-rename-delete-then-unrelated-sibling-create-does-not-hijack-watch only=Some("sibling.txt") events=[Batch([FsEvent { kind: Renamed, path: ".../sibling.txt", old_path: Some(".../a.txt") }, FsEvent { kind: Modified, path: ".../sibling.txt", old_path: None }])]`
  - `FAIL w62-detached-ro-rename-delete-then-unrelated-sibling-create-does-not-repath-doc path="sibling.txt" view=Clean text="sib\\n" disk="sib\\n" events=[FileChanged(sibling.txt), Reloaded(rev=Revision(1))]`
- W62-04:
  - `FAIL w62-single-file-old-name-recreate-emits-no-spurious-content-event-at-new-name only=Some("b.txt") events=[Batch([FsEvent { kind: Renamed, path: ".../b.txt", old_path: Some(".../a.txt") }, FsEvent { kind: Modified, path: ".../b.txt", old_path: None }])]`

## Rows

| id | fix (final tree) | regression tests |
|---|---|---|
| W62-01 | `crates/scode-app/src/poll.rs`: `is_backup_destination` compares all aligned parent component pairs after the common ancestor with `backup_name_matches`; the basename check runs only when parents are unchanged, preserving the W58-02 cross-directory backup-shaped-basename and backup-shaped-dir controls. An outer move plus an inner backup-shaped ancestor (`d/sub/f.txt` -> `e/sub~/f.txt`) now holds `DeletedOnDisk` clean and dirty. | `poll.rs` `w62_tests::w62_01_multi_component_backup_ancestor_holds_clean_and_dirty`; reviewer `w62` multi-component and control probes |
| W62-02 | `crates/scode-app/src/state.rs`, `poll.rs`, `project.rs`: `DocEntry::held_backups: HashSet<PathBuf>` records the per-doc backup destination on `BackupHold` in the exact-rename branch and unpaired dir/file pairing arms. Held paths block pairing by destination-under-held or event source/ancestor/descendant relation in exact rename, unpaired directory, unpaired file and `find_late_pair`. Holds clear on source content reappearing, `repath_doc`, successful save, `resolve_conflict(KeepMine)`, and any reopen/reload (fresh entry). Backup content stays untouched. | `poll.rs` `w62_tests::w62_02_backup_hold_blocks_later_backup_dir_and_file_renames` (clean/dirty), `w62_tests::w62_02_hold_clears_on_source_reappearance_reload_and_resolve`; reviewer `w62` held-then-renamed probes |
| W62-03 | `crates/scode-workspace/src/watch.rs`: single-file fallback still counts existing same-parent raw event paths as candidates (so ambiguity remains `RescanNeeded`), but only retargets when the unique candidate has atomic-overwrite evidence: it is itself named by both `Removed` and `Created`/`Modified` in raw and exists on disk. Created-only sibling noise is not accepted; no evidence or multiple candidates leaves `only` unchanged and emits `RescanNeeded`, never a guessed retarget. Atomic-replace retarget with dot/plain temp names still reports the write. | `watch.rs` `w62_03_single_file_created_only_sibling_fallback_does_not_hijack`, `w62_03_single_file_fallback_requires_overwrite_shape_and_rejects_ambiguity`; `crates/scode-app/tests/w62_fix_app.rs::w62_03_detached_ro_unrelated_sibling_create_does_not_repath_doc`; reviewer `w62` hijack/atomic/ambiguous probes |
| W62-04 | `crates/scode-workspace/src/watch.rs`: rename-chain tracking records when each intermediate/final path was entered; `content_seen` only scans `Created`/`Modified` events at entered new paths after their entering rename, excluding the original `only` path. Old-name recreation noise at A no longer sets `content_changed` or appends synthetic `Modified(B)`; same-batch new-name writes still report. | `watch.rs` `w62_04_old_name_recreate_emits_no_synthetic_modified_at_new_name`; reviewer `w62` old-name-recreate probes |

## Verification

| Check | Result |
|---|---|
| Reviewer `w62` group, final tree | **37 PASS / 0 FAIL**, exit 0, 36 s (`logs/w63-final-probe-w62.txt`); W62-01..04 red checks all green |
| Reviewer main probe | **64 PASS / 0 FAIL / 8 INFO**, exit 0, 72 s (`logs/w63-final-probe-main.txt`) |
| Reviewer `w58` group | **29 PASS / 0 FAIL**, exit 0, 43 s (`logs/w63-final-probe-w58.txt`) |
| Reviewer `w60` group | **48 PASS / 0 FAIL / 6 INFO**, exit 0, 20 s (`logs/w63-final-probe-w60.txt`) |
| Touched crates `cargo test -p scode-app -p scode-index -p scode-workspace -p scode-lsp --all-targets --offline` | **536 passed / 0 failed / 5 ignored**, exit 0 (`logs/w63-crates.txt`) = W62 529 + 7 new (3 poll + 3 watch + 1 integration) |
| Touched crates `--tests --offline -- --ignored` | **5 passed / 0 failed**, exit 0 (`logs/w63-ignored.txt`) |
| Operation-model fuzz (release built from final tree, seed 20261215, `SCRATCH=$HOME/cache/w63-fix-app-fuzz-work`) | canonical trials 0–16 **17 trials / 578 ops / 0 violations / 165.7 s** (`logs/w63-fuzz-canonical.txt`); extended trials 17–29 **13 trials / 442 ops / 0 violations / 127.6 s (>= 120 s)** (`logs/w63-fuzz-extended.txt`); per-op counts identical to W62; both exit 0 |
| TLC, `specs/tla/run.sh`, `TLA2TOOLS_JAR=/home/thragg/nsh/scode/specs/tla/tla2tools.jar` | **5/5 green**: DocSync 363/114, ExtRpc 848/227, LspSync 13701/2461, SaveWatch 6564/1202, SearchCancel 126/28 states generated/distinct; exit 0 (`logs/w63-tlc.txt`) |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | exit 0, 0 warnings (`logs/w63-clippy.txt`) |
| `cargo fmt --all -- --check` | exit 0 (`logs/w63-fmt-check.txt`) |
| `cargo test --workspace --no-fail-fast --offline` | **922 passed / 0 failed / 6 ignored**, exit 0 = HEAD baseline `42ff569` **915 passed / 6 ignored** + 7 new tests, 0 failed (`logs/w63-workspace.txt`) |

## Files changed

| File | Change |
|---|---|
| `crates/scode-app/src/poll.rs` | W62-01 per-component backup predicate; W62-02 hold recording/blocking/clearing; `w62_tests` 3 regression tests |
| `crates/scode-app/src/state.rs` | `DocEntry::held_backups` field |
| `crates/scode-app/src/project.rs` | initialize `held_backups`; clear on save and `resolve_conflict(KeepMine)` |
| `crates/scode-workspace/src/watch.rs` | W62-03 overwrite-evidence fallback and ambiguity/no-evidence `RescanNeeded`; W62-04 entered-path content-event scan; 3 unit regression tests |
| `crates/scode-app/tests/w62_fix_app.rs` | detached RO unrelated-sibling integration test |
| `research/probes/w62-review-app/logs/w63-*` | red-first, final probe, crate, ignored, fuzz, TLC, clippy, fmt, workspace logs |
| `research/notes/w63-fix-app.md` | this note |
