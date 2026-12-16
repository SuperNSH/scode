# W61 — `w61-fix-app`: backup predicate on every path component, single-file retarget for same-batch rename + atomic replace

| | |
|---|---|
| Status | DONE — 2/2 addressed (W60-01, W60-02 fixed), 0 partial, 0 deferred, 0 reverted |
| Owner | w61-fix-app agent (orchestrator t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/briefs/W61-fix-app.md`, `research/notes/w60-review-app.md` (+ `research/probes/w60-review-app/`), `research/notes/w59-fix-app.md`, `docs/adr/0013-shared-editor-document.md`, base `d1b08c5` |

## Method and red-first

Environment: `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w61-fix-app-target`, `PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH`; every cargo invocation waited for `MemAvailable >= 3 GiB` with no sibling cargo/rustc and used `CARGO_BUILD_JOBS=3`, one cargo at a time, no `/tmp`.

Pre-fix reviewer probe built from the worktree's crates at `d1b08c5`: `w55-review-app-probe w60` **41 PASS / 7 FAIL / 6 INFO** (20 s; `research/probes/w60-review-app/logs/w61-red-w60-prefix.txt`). Quoted pre-fix failures (the reviewer's exact lines):

- W60-01:
  - `FAIL w60-attack-dir-backup-rename-with-per-file-event-dir-first-dirtyfalse path=a.txt view=Clean dirty=false text="v1\n" backup="v1\n"`
  - `FAIL w60-attack-dir-backup-rename-with-per-file-event-file-first-dirtyfalse path=a.txt view=Clean dirty=false text="v1\n" backup="v1\n"`
  - `FAIL w60-attack-dir-backup-rename-with-per-file-event-dir-first-dirtytrue path=a.txt view=Clean dirty=true text="USER EDITS 0\n" backup="v1\n"`
  - `FAIL w60-attack-dir-backup-rename-with-per-file-event-file-first-dirtytrue path=a.txt view=Clean dirty=true text="USER EDITS 0\n" backup="v1\n"`
  - `FAIL w60-attack-dir-backup-unpaired-per-file-events-dirtyfalse path=a.txt (is_backup=true) view=Clean dirty=false text="v1\n" backup="v1\n"`
  - `FAIL w60-attack-dir-backup-unpaired-per-file-events-dirtytrue path=a.txt (is_backup=true) view=Clean dirty=true text="USER EDITS 0\n" backup="v1\n"`
- W60-02:
  - `FAIL w60-attack-detached-ro-same-batch-rename-and-atomic-replace-reloads-new-text installed=true path="watched.txt" only=Some(Some(".../docs/watched.txt")) text="v1\n" disk="v2\n" view=Clean events=[]`
  - Pre-fix diagnostic (`logs/w61-red-diag.txt`, `logs/w60-diag.txt`): debounced events for the failing window are only `Remove(Any)[watched2.txt] + Create(File)[watched2.txt] + Access(...)`; `translate` yields `[Removed(watched2.txt), Created(watched2.txt)]` with no `watched.txt` path at all, the `only` filter drops both, and the watcher emits `INFO w60-atomic-diag only=Some(".../a.txt") batches=["Batch([])"]`.

Additional red-first crate tests were added before the implementing edits:

- `poll::w60_tests` **3 passed / 3 failed** pre-fix (`logs/w61-red-poll.txt`): exact dir rename + per-file events, unpaired same-batch and unpaired cross-batch all failed with `left: ".../proj/d~/a.txt" right: ".../proj/d/a.txt"`; the pre-existing exact dir decision, late-pair and cross-directory controls passed by design.
- `watch::tests::single_file_watcher_same_batch_rename_then_atomic_replace_retargets_and_reports_write` failed pre-fix with `timed out waiting for same-batch rename+atomic replace; only=Some(".../watched.txt") batch=[]` (`logs/w61-red-watch.txt`).

## Rows

| id | fix (final tree) | regression tests |
|---|---|---|
| W60-01 | `crates/scode-app/src/poll.rs`: `is_backup_destination(source, dest)` now walks path components from the root and applies `backup_name_matches` to the first differing component pair. This rejects a backup-shaped ancestor directory component (`d/a.txt` → `d~/a.txt`) as well as the basename, and rejects every descendant through the same single `pair_destination` used by the exact `Renamed` arm (including per-file events after the directory event, either order), the unpaired file and directory arms (same-batch and cross-batch), and `find_late_pair`. Cross-directory renames whose destination basename is backup-shaped still follow because the first differing component is the directory name, preserving the W59 same-directory predicate rule and the documented W58-02 trade-off per component. | `poll.rs` `w60_tests` 6 tests: exact dir + per-file (dir-first/file-first × clean/dirty), unpaired same-batch and cross-batch × clean/dirty, `find_late_pair` × clean/dirty, genuine dir rename to backup shape × clean/dirty, cross-directory backup-shaped basename control; `crates/scode-app/tests/w60_fix_app.rs::w60_01_real_watcher_directory_rename_to_backup_shape_stays_deleted_at_source`; reviewer `w60` directory probes |
| W60-02 | `crates/scode-workspace/src/watch.rs`: `convert` resolves a single-file retarget from the batch's full raw event set before filtering. It follows `Renamed` edges from the watched path in any order (collapsing multi-hop chains to one `Renamed(original → final)`), and when debouncer-full's rename-cache collapse drops the watched source entirely (only `Removed(B)`/`Created(B)` remain while `A` is missing and unnamed), a fallback selects the unique existing, non-ignored event path `B` in the same parent directory, retargets `only` to `B`, and emits a synthetic `Renamed(A → B)` plus the new-name write. `content_changed` preserves/reports the write; a retarget never yields an empty batch, and a missing watched path with an empty filtered batch and no resolvable target emits `RescanNeeded` instead of silence. W58-03 rename+write and old-name-noise behavior is preserved. | `watch.rs` `single_file_watcher_same_batch_rename_then_atomic_replace_retargets_and_reports_write` (dot and non-dot temp names); `crates/scode-app/tests/w60_fix_app.rs::w60_02_detached_ro_same_batch_rename_and_atomic_replace_reloads_new_text`; reviewer `w60` chain and atomic probes |

## Verification

| Check | Result |
|---|---|
| Reviewer `w60` group rebuilt from final tree | **48 PASS / 0 FAIL / 6 INFO**, exit 0, 20 s (`logs/w61-probe-final-w60.txt`); includes all 7 pre-fix failures plus the controls; `w60diag` final shows `only=.../b.txt` with `Renamed(a→b), Modified(b)` for dot and non-dot temp names (`logs/w61-probe-final-diag.txt`) |
| Reviewer main probe | **64 PASS / 0 FAIL / 8 INFO**, exit 0, 72 s (`logs/w61-probe-final-main.txt`) |
| Reviewer `w58` group | **29 PASS / 0 FAIL**, exit 0, 43 s (`logs/w61-probe-final-w58.txt`) |
| Touched crates `cargo test -p scode-app -p scode-index -p scode-workspace -p scode-lsp --all-targets --offline` | **529 passed / 0 failed / 5 ignored**, exit 0 (`logs/w61-crates.txt`) |
| Touched crates `--tests -- --ignored` | **5 passed / 0 failed**, exit 0 (`logs/w61-ignored.txt`) |
| Operation-model fuzz (release built from final tree, seed 20261215, `SCRATCH=$HOME/cache/w61-fix-app-fuzz-work`) | canonical trials 0–16 **17 trials / 578 ops / 0 violations / 165.2 s**; extended trials 17–29 **13 trials / 442 ops / 0 violations / 127.7 s (>= 120 s)**; per-op counts identical to W59; exit 0 (`logs/w61-fuzz-canonical.txt`, `.../w61-fuzz-extended.txt`) |
| TLC, `specs/tla/run.sh`, `TLA2TOOLS_JAR=/home/thragg/nsh/scode/specs/tla/tla2tools.jar` | **5/5 green**: DocSync 363/114, ExtRpc 848/227, LspSync 13701/2461, SaveWatch 6564/1202, SearchCancel 126/28; exit 0 (`logs/w61-tlc.txt`) |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | exit 0, 0 warnings (`logs/w61-clippy.txt`) |
| `cargo fmt --all -- --check` | exit 0 (`logs/w61-fmt-check.txt`) |
| `cargo test --workspace --no-fail-fast --offline` | **915 passed / 0 failed / 6 ignored**, exit 0 = HEAD baseline 906 (W59 `c83e411`; commits to `d1b08c5` change no test count) + 9 new (6 poll + 1 watch + 2 integration) (`logs/w61-workspace.txt`) |

## Files changed

| File | Change |
|---|---|
| `crates/scode-app/src/poll.rs` | W60-01 component-wise backup predicate + updated decision doc; `w60_tests` 6 tests |
| `crates/scode-workspace/src/watch.rs` | W60-02 full-raw retarget, chain collapse, atomic-overwrite fallback/synthetic event/rescan guard; 1 unit test |
| `crates/scode-app/tests/w60_fix_app.rs` | 2 integration tests (W60-01 real-watcher dir backup, W60-02 detached RO atomic replace) |
| `research/probes/w60-review-app/logs/w61-*` | red-first, final probe, crate, fuzz, TLC, clippy, fmt, workspace logs |
| `research/notes/w61-fix-app.md` | this note |
