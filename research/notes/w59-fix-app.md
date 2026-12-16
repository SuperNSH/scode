# W59 — `w59-fix-app`: one backup predicate across every pairing shape, single-file retarget on same-batch rename, shared `save_as` drain

| | |
|---|---|
| Status | DONE — 4/4 addressed (W58-01/03/04 fixed; W58-02 documented owner decision), 0 partial, 0 deferred, 0 reverted |
| Owner | w59-fix-app agent (orchestrator t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/briefs/W59-fix-app.md`, `research/notes/w58-review-app.md` (+ `research/probes/w58-review-app/`), `research/notes/w57-fix-app.md`, `docs/adr/0013-shared-editor-document.md`, base `388b535` |

## Method and red-first

Environment: `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w59-fix-app-target`, `PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH`; every cargo invocation waited for `MemAvailable >= 3 GiB` and used `CARGO_BUILD_JOBS=3`, one cargo at a time, no `/tmp`.

Pre-fix reviewer probe built from the worktree's `crates/scode-app/src` at `388b535` (crates identical to the W58 audit): `w55-review-app-probe w58` **7 FAIL lines** (3 real findings: W58-01 unpaired, W58-03 same-batch, W58-04 save_as; 4 W58-02 genuine-rename expectations later corrected to the owner decision; `research/probes/w58-review-app/logs/w59-red-w58-prefix.txt`). Rows were fixed in order W58-01 → W58-04; new crate tests added for each shape, then the reviewer probe rebuilt against the final tree.

Quoted pre-fix failures (the reviewer's exact lines, `research/probes/w58-review-app/logs/w59-red-w58-prefix.txt`):

- W58-01: `FAIL attack-w58-backup-rename-unpaired-batch-timing-keeps-doc-on-the-real-file-and-leaves-the-backup-untouched path_after_batch1=a.txt~ path_final=a.txt~ view=Clean dirty=true text="USER EDITS\n" save=Ok(".../a.txt~") backup_written=USER EDITS\n real="EXTERNAL v2\n" ev1=[Conflict(DeletedOnDisk), FileChanged(a.txt~)] ev2=[FileChanged(a.txt), FileChanged(a.txt)]`.
- W58-02 (pre-fix finding, later decision): `FAIL attack-w58-genuine-external-rename-to-each-backup-shape-follows-the-file failures=["variant ~: expected dest=v0.txt~ got path=v0.txt view=DeletedOnDisk ...", ...]`; real watcher `path="a.txt" text="v1\n" view=DeletedOnDisk dirty=false events=[Conflict(DeletedOnDisk)]`; dirty `path="d.txt" view=DeletedOnDisk dirty=true`; detached RO `path=Some("watched.txt") only=Some(Some(".../watched.txt")) text="v1\n" view=Some(DeletedOnDisk) events=[Conflict(DeletedOnDisk)]`.
- W58-03: `FAIL attack-w58-detached-ro-rename-and-write-to-new-name-in-the-same-debounce-batch-reloads-the-write installed=true path=Some("watched2.txt") only=Some(Some(".../watched2.txt")) text="v1\n" disk="v2\n" view=Some(Clean) events=[FileChanged(watched2.txt)]`.
- W58-04: `FAIL attack-w58-shared-save-as-keystroke-at-pending-guard-saves-instead-of-headless-refusal fired=1 res_err=Some((Conflict, "editor value is ahead of the mirror (pending); drain via document_edited first")) dirty=true text="TYPED base\nX" target_disk="" path_after="a.txt"`.

Additional red-first crate tests added before the implementing edit: `poll::w59_tests` `w58_01_unpaired_same_batch_backup_keeps_source_clean_and_dirty`, `...cross_batch...`, `...find_late_pair...` failed pre-fix with `left: ".../proj/a.txt~" right: ".../proj/a.txt"` (3 failed / 2 passed; `research/probes/w58-review-app/logs/w59-red-poll-w59-prefix.txt`); `crates/scode-app/tests/w59_fix_app.rs::w58_04_shared_save_as_keystroke_at_pending_guard_saves_snapshot` failed pre-fix with `left: Err(Conflict) right: Ok(".../proj/b.txt")` (`research/probes/w58-review-app/logs/w59-integration-prefix-w58-04.txt`).

Probe-side expectation correction for W58-02 (owner decision, documented here per brief): the reviewer probe's genuine-rename-to-backup-shape assertions were written for the pre-decision "follow the file" behavior. They now expect `DeletedOnDisk` at the old path with the backup untouched for all six variants, the real watcher (clean and dirty) and the detached RO watch (only filter stays on the old path). The four probes are renamed `decision-w58-*`; all other probes unchanged. The decision and trade-off are recorded on `is_backup_destination` in `crates/scode-app/src/poll.rs`: **vim/emacs backup-rename saves are never followed onto the backup; a user who deliberately renames a file to a backup-shaped name (`x.orig`, `x~`, `#x#`, ...) gets `DeletedOnDisk` at the old path and must reopen/find the moved file.**

**Owner line (W58-02):** keep vim/emacs backup-rename saves safe (never follow a backup-shaped name, even with the source absent) at the cost of a user who intentionally renames a file to a backup-shaped name (`x.orig`, `x~`, `#x#`, timestamp, ...) seeing `DeletedOnDisk` at the old path; reopening/finding the moved file is the resolution path.

## Rows

| id | fix (final tree) | regression tests |
|---|---|---|
| W58-01 | `crates/scode-app/src/poll.rs`: single `is_backup_destination(source, dest)` predicate plus single `pair_destination(source, dest, content_identity_matches)` decision (`BackupHold` before evidence) used by the exact `Renamed` arm, the unpaired file and directory pairing arms (same-batch and cross-batch), and `find_late_pair`; a backup-shaped destination is never followed even with matching hash/identity. Exact `Renamed` keeps the doc at the source: source present → `doc_content_observed(source)` (clean reload / dirty `ChangedOnDisk`), source absent → `DeletedOnDisk` at old path; unpaired/cross-batch/late-pair backup candidates are skipped, leaving the doc `DeletedOnDisk` at old path until the source reappears. Detached RO single-file watch is reset to the old path on a backup hold. | `poll.rs` `w59_tests`: 4 W58-01 tests covering the four shapes (exact, unpaired same-batch, unpaired cross-batch, find-late-pair) × clean/dirty (the 5th module test pins W58-02 below), plus W57 tests kept green; `crates/scode-app/tests/w59_fix_app.rs` real-watcher backup tests; reviewer `w58` backup/watcher probes |
| W58-02 | Decision, not a code change beyond W58-01's unconditional backup hold: never follow a backup-shaped name even when the source is absent; doc comment on `is_backup_destination` records the owner trade-off. Genuine external rename to a backup-shaped name stays `DeletedOnDisk` at the old path for clean/dirty docs, real watcher and detached RO; backup file untouched; source rewrite later reloads/conflicts at the old path. Reviewer probe expectations adjusted as above. | `poll.rs` `w58_02_genuine_rename_to_backup_shape_stays_deleted_at_source_clean_and_dirty` (both names × clean/dirty); `crates/scode-app/tests/w59_fix_app.rs` two real-watcher tests (clean + dirty, including source rewrite recovery); reviewer `decision-w58-*` probes |
| W58-03 | `crates/scode-workspace/src/watch.rs`: `Watcher::convert` scans `raw` for `Renamed` whose `old_path` equals `only` and retargets `self.only` to the new path (including chains) before the `only` retain, so later same-batch new-name events survive and old-name recreation noise is dropped; when a single-file retarget also had a same-batch content event, the coalesced batch carries the new-name `Modified` so the app reloads the write. | `watch.rs`: `single_file_watcher_same_batch_rename_then_write_retargets_and_reports_new_name`, `single_file_watcher_same_batch_rename_then_old_name_recreate_drops_old_noise`; `crates/scode-app/tests/w59_fix_app.rs::w58_03_detached_ro_same_batch_rename_and_write_reloads_new_text`; reviewer watcher probe |
| W58-04 | `crates/scode-app/src/gaps.rs` `save_as`: mirrors W55-05 `save_locked` — snapshot taken before the shared pending guard, headless pending refusal kept (`!shared`), shared saves never refuse at the guard, write once, `mark_saved_current(rev)` and drain if still pending and `!marked`; one-snapshot revision/text used for the write and report. | `crates/scode-app/tests/w59_fix_app.rs::w58_04_shared_save_as_keystroke_at_pending_guard_saves_snapshot` (guard saves the pre-guard snapshot dirty, retry writes the keystroke); reviewer drain probe |

## Verification

| Check | Result |
|---|---|
| Reviewer probe final `w58` group, rebuilt against final tree | **29 PASS / 0 FAIL**, exit 0 (`research/probes/w58-review-app/logs/w59-probe-final-w58.txt`, 43 s); includes both `decision-w58-*` controls and the unpaired/same-batch/watcher/drain attacks |
| Reviewer main probe (W55/W54 closure checks) | **64 PASS / 0 FAIL / 8 INFO**, exit 0 (`research/probes/w58-review-app/logs/w59-probe-final-main.txt`, 72 s) |
| Touched crates `cargo test -p scode-app -p scode-index -p scode-workspace -p scode-lsp --all-targets --offline` | **520 passed / 0 failed / 5 ignored**, exit 0 (`research/probes/w58-review-app/logs/w59-crates.txt`) |
| Touched crates `--tests -- --ignored` | **5 passed / 0 failed**, exit 0 (`research/probes/w58-review-app/logs/w59-ignored.txt`) |
| Operation-model fuzz (release built from final tree, seed 20261215, `SCRATCH=$HOME/cache/w59-fix-app-fuzz-work`) | canonical trials 0–16 **17 trials / 578 ops / 0 violations / 165.8 s**; extended trials 17–29 **13 trials / 442 ops / 0 violations / 127.6 s (>= 120 s)**; per-op counts identical to W58 and earlier logs; exit 0 (`research/probes/w58-review-app/logs/w59-fuzz-canonical.txt`, `.../w59-fuzz-extended.txt`) |
| TLC, `specs/tla/run.sh`, `TLA2TOOLS_JAR=/home/thragg/nsh/scode/specs/tla/tla2tools.jar` | **5/5 green**: DocSync 363/114, ExtRpc 848/227, LspSync 13701/2461, SaveWatch 6564/1202, SearchCancel 126/28; exit 0 (`research/probes/w58-review-app/logs/w59-tlc.txt`) |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | exit 0, 0 warnings (`research/probes/w58-review-app/logs/w59-clippy.txt`) |
| `cargo fmt --all -- --check` | exit 0 (`research/probes/w58-review-app/logs/w59-fmt-check.txt`) |
| `cargo test --workspace --no-fail-fast --offline` | **906 passed / 0 failed / 6 ignored**, exit 0 = W58 HEAD baseline 895 + 11 new (5 poll + 2 watch + 4 integration); `research/probes/w58-review-app/logs/w59-workspace.txt` |

## Files changed

| File | Change |
|---|---|
| `crates/scode-app/src/poll.rs` | W58-01 single predicate/decision across Renamed + unpaired + cross-batch + find_late_pair; W58-02 predicate doc comment; backup-hold watcher reset; `w59_tests` 5 tests |
| `crates/scode-app/src/gaps.rs` | W58-04 `save_as` shared pending guard/snapshot/drain |
| `crates/scode-app/tests/w59_fix_app.rs` | 4 integration tests (W58-02 clean/dirty real watcher, W58-03 same-batch RO, W58-04 save_as) |
| `crates/scode-workspace/src/watch.rs` | W58-03 single-file retarget before filter + new-write event preservation; 2 unit tests |
| `research/probes/w58-review-app/probe/src/w58.rs`, `README.md` | W58-02 expectation correction (`decision-w58-*`) |
| `research/probes/w58-review-app/logs/w59-*` | pre-fix red, final probe, tests, clippy/fmt, workspace, fuzz, TLC logs |
