# W46 — `w46-fix-app`: W45 app + LSP findings fixed (7/7)

| | |
|---|---|
| Status | DONE |
| Owner | w46-fix-app agent (orchestrator t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/briefs/W46-fix-app.md`, `research/notes/w45-review-app.md`, `research/notes/w45-review-lsp.md`, `research/notes/w43-shared-doc-app.md`, reviewer probes under `research/probes/w45-review-app/` and `research/probes/w45-review-lsp/` |

Verdict: **7/7 rows fixed** — W45-01 (high), W45-02, W45-03, W45-04, W45-05 (medium), W45-06, W45-L01 (low). Every row was red-first on the reviewer's probe scenario (quoted below from pre-fix runs on this tree at `2f6b9c4`), then fixed and re-verified with a committed regression test plus the reviewer probe re-run.

Execution order was critical/high first: W45-01, W45-02, W45-03, W45-04, W45-05, W45-06, W45-L01. Memory rule honoured throughout: `free -m` checked before every cargo invocation (waited in 10 s steps until >= 3 GiB available; observed 3.5–4.1 GiB), `CARGO_BUILD_JOBS=3`, one cargo build at a time, `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w46-fix-app-target`, PATH with `$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin` in every shell. No subagents used.

## W45-01 HIGH — read-only survives reload/revert/resolve(Reload)

Red (pre-fix, committed test `attack_ro_reload_outside_doc_stays_readonly`):

```
attack-ro-reload-outside-doc-stays-readonly: reloaded_read_only=false expected true
```

Reviewer probe on pre-fix HEAD recorded the same class with a completed overwrite: `reloaded_read_only=false save=Ok(SaveReport { ... bytes_written: 28 ... }) bytes_after=[111, 117, 116, 115, 105, 100, 101, 10, 114, 101, 119, 114, 105, 116, 116, 101, 110, ...]` (`research/probes/w45-review-app/logs/probe-head.txt`).

Fix: `read_only` is carried on the document entry across recreation. `reload_document` captures `entry.read_only` before closing and re-inserts the path into `readonly_paths` before rebuilding the replacement entry (revert and resolve-`Reload` both route through `reload_document`); on rebuild failure the path set is re-derived from entries (`crates/scode-app/src/project.rs:1808`, `:1820-1826`). `readonly_paths` is now maintained as a set derived from entries via `refresh_readonly_path` (`crates/scode-app/src/state.rs:115`), applied at close (`project.rs:352`), so a fresh close+normal-reopen still clears the flag (W40-05 per-open semantics preserved) while recreation of the same open does not.

Tests: `attack_ro_reload_outside_doc_stays_readonly` (outside-root file: reload, edit, save refused `E_PERMISSION`, bytes unchanged), `attack_ro_revert_and_resolve_reload_stay_readonly` (both arms).

## W45-02 MEDIUM — rename/repath moves the read-only flag with the entry

Red (pre-fix):

```
attack-ro-rename-then-close-clears-old-path-flag: recreated_a_read_only=true expected false
watcher repath must not leak read-only to the old path: recreated_a_read_only=true expected false
```

(the second line is the deterministic `process_fs_event` unit test run against the fix with the two `repath_doc` refresh lines temporarily removed — mutant red, then restored).

Fix: every repath now re-derives the path set for old and new paths from the entry flag — API `rename_file` (`project.rs:1527-1528`, folder descendants included), watcher `repath_doc` (`poll.rs` repath tail), and `save_as` (`gaps.rs` repath tail); `open_document_read_only` also re-derives on open failure instead of leaking the inserted path (`intel.rs`).

Tests: `attack_ro_rename_then_close_clears_old_path_flag` (renamed doc stays read-only and save-refused at the new path; close + recreate at old path opens editable), `poll::w26_tests::w46_ro_watcher_repath_moves_readonly_flag` (deterministic watcher-repath unit test; an earlier real-watcher integration version was replaced because it timed out under full-suite parallel load — same `repath_doc` code path, no timing dependence).

## W45-03 MEDIUM — `reopen_with_encoding(Guessed)` keeps the concrete detected encoding

Red (pre-fix):

```
attack-eol-reopen-guessed-utf16le-keeps-crlf-bytes: saved_bytes=[239, 187, 191, 97, 13, 10, 98, 13, 10] original=[255, 254, 97, 0, 13, 0, 10, 0, 98, 0, 13, 0, 10, 0]
```

Fix: the `Guessed` branch of `reopen_with_encoding` stores `decoded.encoding` — the concrete BOM-detected encoding (e.g. `Utf16Le` with `bom=true`) — instead of discarding it and storing `Guessed`; `Guessed` is stored only when `decode()` itself returned `Guessed` (chardetng label kept) (`gaps.rs:537-557`, stored at `:577`). No `encoding.rs` change was needed: `encode()` already round-trips concrete UTF-16+BOM, so the fix stays inside `scode-app` (brief allowed `encoding.rs` for this row but did not require it).

Test: `attack_eol_reopen_guessed_utf16le_keeps_crlf_bytes` (exact bytes unchanged after reopen+save, `Eol::Crlf` kept). W12 encoding behaviour is covered by the workspace `scode-workspace` suite in the full run below.

## W45-04 MEDIUM — nested `.gitignore` stack for `list_dir`

Red (pre-fix):

```
attack-list-dir-nested-gitignore-in-subdir-applies: sub_names=["ignored.txt", "keep.txt"] must not contain ignored.txt
```

Fix: new `FffIndex::ignore_matches` in `fff_engine.rs:794` builds a per-directory matcher stack (root to the candidate's parent, cached per directory; `.gitignore` + `.ignore` per level, `.git/info/exclude` at the root via `build_dir_ignore_matcher` at `fff_engine.rs:1037`), evaluated deepest-first so a nested negation wins over a root pattern and a nested ignore wins over a root negation — the index walker's semantics. `list_dir` now calls `ignore_matches` (`gaps.rs`); `root_ignore_matches` is unchanged for existing callers. Matcher-only change in `scode-index`, per brief scope.

Tests: `attack_list_dir_nested_gitignore_in_subdir_applies` (root `*.log` + `!keep.log` + `build/` + files.exclude regressions plus nested `sub/.gitignore`), `fff_engine::tests::ignore_matches_applies_nested_gitignore_stack` (unit: root `*.log`, sub `ignored.txt`, sub `!keep.log` negation beats root).

## W45-05 MEDIUM — trial 19: stale KeepMine consent masked a second deletion

Red (pre-fix, operation-model fuzz trial 19 alone, seed 20261215, repointed harness in `$HOME/cache/w46-fuzz`):

```
VIOLATION ext_delete conflict doc DocHandle(2) left=Clean right=DeletedOnDisk dirty=false deleted=true changed=false consented=false
VIOLATION edit2 conflict doc DocHandle(2) left=Clean right=DeletedOnDisk dirty=false deleted=true changed=false consented=false
VIOLATION ext_delete conflict doc DocHandle(2) left=Clean right=DeletedOnDisk dirty=false deleted=true changed=false consented=false
trial 19 violations=3
```

Focused committed test on pre-fix code:

```
trial-19 seq31 shape: clean doc deleted again after KeepMine+recreate must be DeletedOnDisk, got Clean path=".../folder7/capi1312.txt"
  left: Clean
 right: DeletedOnDisk
```

Root cause (traced with a temporary `FSEVENT` log in `process_fs_event`, since removed): the watcher `Removed` event was delivered and processed — `deleted=true` was set — but the conflict view returned `Clean`. Trial 19's sequence deletes the clean doc (episode 1, correctly `DeletedOnDisk`), the model calls KeepMine (`consented=true`), the file is recreated externally (clean resync; `DocFileState::external_write` clean branch deliberately leaves consent untouched, per SaveWatch), renamed, then deleted again (episode 2, seq31). `deleted_on_disk()` for a clean buffer sets `deleted` without clearing `consented`, and `conflict()` checks `consented && !conflict` before `deleted`, so stale consent from episode 1 masked episode 2 forever.

Fix (app layer, `poll.rs:19`): `mark_deleted_on_disk` clears `consented` when a deletion is newly observed (`deleted` false→true), at all three watcher deletion sites (folder descendants, vanished-between-event-and-read, exact `Removed`). A duplicate `Removed` for the same episode still keeps recorded consent (W15-L6 view unchanged: KeepMine on the current deletion still clears the banner and the next save recreates the file). Workspace `DocFileState` and the SaveWatch model are untouched, preserving the spec'd clean-write consent semantics.

Test: `attack_ext_delete_clean_doc_in_renamed_folder_marks_deleted_on_disk` reproduces trial 19's shape deterministically (api rename → ext rename → folder rename ×2 → delete → KeepMine → recreate → ext rename → delete; second deletion must be `DeletedOnDisk`).

## W45-06 LOW — poll-wake proof discriminates on every platform

Red evidence: the pre-fix discrimination assert was `#[cfg(target_os = "linux")]`-only (`/proc` voluntary switches); off-Linux only the elapsed `<2s` + `StaleDropped` asserts remained, which a 3 ms sleep loop also passes (reached the new assert under the mutant below without tripping either old one).

Fix: `CompletedHub` gains a relaxed-atomic `poll_iterations` counter incremented once per `poll_events` loop pass (`types.rs:867`, `:983-988`; getter `#[cfg(test)]` for clippy dead-code), and `w31_poll_events_wakes_on_hub_push` asserts the portable delta bound `<= 10` iterations during the 800 ms blocking poll on every platform, in addition to the existing Linux switches assert (`poll.rs:1228`, `:1245-1250`).

Mutant red (condvar wait temporarily replaced with a 3 ms sleep loop, then restored):

```
w31 poll wake: poll iterations 255 during poll to hub push at 800ms (bound 10; 3ms sleep loop >= 100, condvar wait <= 2)
```

## W45-L01 LOW (scode-lsp) — `prepareRename` bare-boolean decode

Red (reviewer's `prepfalse` probe, run on pre-fix code in this tree; identical to `research/probes/w45-review-lsp/prepfalse-head.txt`):

```
prepfalse mode=false open_ok=true prepare_rename=Err(ScodeError { code: Parse, message: "prepareRename response: data did not match any variant of untagged enum PrepareRenameResponse at line 1 column 44", ... })
prepfalse mode=true open_ok=true prepare_rename=Err(ScodeError { code: Parse, ... at line 1 column 43 ... })
prepfalse mode=objfalse open_ok=true prepare_rename=Ok(None)
prepfalse mode=objtrue open_ok=true prepare_rename=Ok(None)
prepfalse mode=range open_ok=true prepare_rename=Ok(Some(PrepareRenameOut { ... }))
prepfalse mode=null open_ok=true prepare_rename=Ok(None)
```

Fix (`client.rs` only): extracted `decode_prepare_rename` (`client.rs:852`), used by `Client::prepare_rename` (`client.rs:2180`). Bare `true` → `Ok(None)` (local fallback valid); bare `false` and `{"defaultBehavior":false}` → distinct not-renameable `Err(E_LSP)` with detail (`textDocument/prepareRename returned false` / `... defaultBehavior false`), which the app propagates with `?` — no local fallback at a position the server declared not renameable. `{"defaultBehavior":true}` → `Ok(None)`; Range/RangeWithPlaceholder and null unchanged. The internal best-effort prepare inside `Client::rename` is untouched (not part of this row).

Post-fix probe:

```
prepfalse mode=false prepare_rename=Err(ScodeError { code: Lsp, message: "prepareRename: position is not renameable (server returned false)", detail: Some("textDocument/prepareRename returned false"), ... })
prepfalse mode=true prepare_rename=Ok(None)
prepfalse mode=objfalse prepare_rename=Err(ScodeError { code: Lsp, message: "prepareRename: position is not renameable (server returned defaultBehavior false)", detail: Some("textDocument/prepareRename returned defaultBehavior false"), ... })
prepfalse mode=objtrue prepare_rename=Ok(None)
prepfalse mode=range prepare_rename=Ok(Some(PrepareRenameOut { range: LineColRange { start: LineCol { line: 0, column_utf16: 0 }, end: LineCol { line: 0, column_utf16: 5 } }, placeholder: None }))
prepfalse mode=null prepare_rename=Ok(None)
```

Test: `client::tests::decode_prepare_rename_bare_bool_and_default_behavior` (all six wire shapes at the decoder).

## Verification (final code, HEAD `2f6b9c4` + this diff)

| Check | Result |
|---|---|
| New committed tests | 9 new: 6 in `crates/scode-app/tests/w46_fix_app.rs`, 1 in `poll.rs` (`w46_ro_watcher_repath_moves_readonly_flag`), 1 in `fff_engine.rs`, 1 in `client.rs`; `w31_poll_events_wakes_on_hub_push` extended (same test) |
| Touched crates (`-p scode-app -p scode-index -p scode-workspace -p scode-lsp --all-targets`) | 452 passed / 0 failed / 5 ignored |
| `--ignored` (same crates) | 5 passed / 0 failed (app real rust-analyzer, app w32 100k-list, index ×2 streams, lsp real server) |
| Workspace (`cargo test --workspace --no-fail-fast`) | 831 passed / 0 failed / 6 ignored = HEAD total 822 + 9 new, on final code |
| Clippy (`--workspace --all-targets -- -D warnings`) | exit 0 |
| Fmt (`cargo fmt --all -- --check`) | exit 0 |
| Operation-model fuzz canonical (seed 20261215, trials 0–16) | 17 trials / 578 ops / 0 violations / 165.4 s |
| Operation-model fuzz extended (trials 17–24, incl. trial 19) | 8 trials / 272 ops / 0 violations / 78.0 s; per-op counts identical to the pre-fix extended log |
| Reviewer app probe (post-fix) | 49 PASS / `FAILURES 0 []` (pre-fix: 43 PASS / 6 FAIL on the same checks) |
| Reviewer LSP `prepfalse` probe (post-fix) | false/objfalse → `Err(E_LSP)` not-renameable with detail; true/objtrue → `Ok(None)`; range → `Ok(Some(...))`; null → `Ok(None)` |

Workspace flake disclosure: the documented `w18_m2_external_rename_at_index_ready_repaths_regression` watcher-timing flake (recorded in W43/W44 notes: fails under full-suite parallel load, passes isolated) fired on two of the full-workspace runs during this session (830 passed / 1 failed, sole failure w18_m2; isolated rerun passes in 0.88 s, app-only suites pass) and passed on the complete final-code run above (831/0) and on an earlier complete run. One intermediate run also timed out this change's original real-watcher RO-repath integration test under load; that test was replaced with the deterministic `process_fs_event` unit test, after which the final run is clean.

## Files changed

| File | Change |
|---|---|
| `crates/scode-app/src/state.rs` | `refresh_readonly_path` derived-set helper |
| `crates/scode-app/src/project.rs` | RO carried across `reload_document` recreation; close + `rename_file` repath refresh |
| `crates/scode-app/src/poll.rs` | `repath_doc` RO refresh; `mark_deleted_on_disk` episode consent clearing (×3 sites); poll-iteration counter hook + portable w31 discrimination assert; deterministic watcher-repath RO unit test |
| `crates/scode-app/src/types.rs` | `CompletedHub::poll_iterations` counter (getter `#[cfg(test)]`) |
| `crates/scode-app/src/gaps.rs` | `list_dir` uses nested `ignore_matches`; `save_as` RO refresh; `Guessed` reopen stores concrete encoding |
| `crates/scode-app/src/intel.rs` | RO open failure re-derives the path set |
| `crates/scode-index/src/fff_engine.rs` | `ignore_matches` nested gitignore stack + unit test (matcher only) |
| `crates/scode-lsp/src/client.rs` | `decode_prepare_rename` bare-bool/defaultBehavior handling + unit test (W45-L01 only) |
| `crates/scode-app/tests/w46_fix_app.rs` | 6 regression tests (W45-01 ×2, W45-02, W45-03, W45-04, W45-05) |

Scope notes: no `docs/` edits; `scode-workspace/src/encoding.rs` and `save.rs` untouched (W45-03 fix is app-side over `decode()` output; W45-05 fix is app-side episode handling over the workspace state machine); mock server and `Client::rename` internal prepare untouched; no new code comments (the single added doc line in `fff_engine.rs` is required by `#![deny(missing_docs)]`).

For the owner:

1. W45-05's root cause lives at the app/workspace seam: `DocFileState::conflict()`'s consent-first view (W15-L6) is correct within one deletion episode, but consent has no episode scope in the workspace state machine. The app now clears it on a newly observed deletion; if a future spec pass touches SaveWatch, episode-scoping consent in `deleted_on_disk()` itself would be the deeper fix.
2. `Client::rename`'s internal best-effort `prepareRename` (Range-only decode) still ignores bare-boolean/defaultBehavior:false answers and proceeds to the rename request; the row scoped only `prepare_rename`, but a server that declares a position not renameable there relies on the rename request itself to refuse.
3. Full-workspace runs on this box intermittently trip the pre-existing `w18_m2` watcher flake (see disclosure above); it is unrelated to this diff (isolated pass, app-only pass, one complete clean workspace run).