# W51 — `w51-fix-app`: close the W48 app findings (shared resync/open, EOL, detached RO watcher, ignore precedence, rename prepare)

| | |
|---|---|
| Status | DONE — 8/8 closed, 0 partial, 0 deferred, 0 reverted |
| Owner | w51-fix-app agent (orchestrator t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/briefs/W51-fix-app.md`, `research/notes/w48-review-app.md`, `research/probes/w48-review-app/probe`, `research/notes/w43-shared-doc-app.md`, `docs/adr/0013-shared-editor-document.md`, base `8d34c39` |

Method: the 10 app tests (`crates/scode-app/tests/w51_fix_app.rs`) and the fff unit test (`crates/scode-index/src/fff_engine.rs:1691`)
were written first and run on the pre-fix tree — red, all at once: `red-w51-app-prefix.txt` `test result: FAILED. 0 passed; 10 failed`,
`red-w51-tests-prefix.txt` fff unit `0 passed; 1 failed`. Then one row fixed at a time, then the W48 probe rebuilt against this tree.
Logs `$HOME/cache/w51-logs/*.txt` (scratch, not committed; lines quoted here). Guards: `CARGO_TARGET_DIR=$HOME/cache/w51-fix-app-target`,
`TMPDIR=$HOME/cache/tmp`, `CARGO_BUILD_JOBS=3`, every cargo gated on no sibling cargo/rustc and ≥ 3 GiB `MemAvailable`.

## Rows

| id | sev | fix (file:line) | regression test: red on pre-fix → green |
|---|---|---|---|
| W48-02 | high | `crates/scode-app/src/state.rs:475-543` shared `DocumentRef::resync`: one snapshot; equal text → no-op delta (`:477`); `is_dirty()` → `E_CONFLICT` (`:488`); otherwise exactly one whole-replace batch carrying `base_revision = snapshot.revision()` (`:493-516`), so an editor that typed since rejects it as stale; sink `Err` returned unchanged (`:542`); the 3× retry loop is deleted | `attack_shared_resync_retry_preserves_concurrent_typing`: `reopened=Ok(DocHandle(1)) expected Err after sink rejection` (probe `fake="disk\n" dirty=Ok(false)`) → `Err(Conflict)`, editor `"TYPED one\n"`, `dirty=true` |
| W48-01 | high | `crates/scode-app/src/project.rs:214-251` `open_document_shared_locked`: existing `Shared` + same source id → same handle (`:226-230`); `Shared` + other source → `E_CONFLICT` (`:231-237`); `Headless` → converted in place (`:249`) iff `source.snapshot().text() == entry.doc.text()` (`:239`), else `E_CONFLICT` with detail (`:240-247`). Same entry, so the RO flag, syntax and LSP state are kept | `attack_shared_open_over_readonly_headless_attaches` / `…_editable_…`: `shared=false text="fn a() {}\n"`; `…_headless_mismatched_snapshot_conflicts` and `…_shared_different_source_conflicts`: `opened=Ok(DocHandle(1)) expected E_CONFLICT` → `shared=true`, fake insert visible (`"fn Xa() {}\n"`), RO doc `read_only=true`, save → `Permission`, no unshared handle ever returned |
| W48-03 | medium | `crates/scode-app/src/poll.rs:100-107` (`settle_deleted_after_repath`) and `:589-598` (`process_fs_event`): resync `Err` → `external_write_observed(hash, mtime)`, `conflict = true`, `consented = false`, `AppEvent::Conflict{ChangedOnDisk}` (+ `refresh_file_identity`, `:597`) | `attack_shared_watcher_sink_rejection_surfaces_conflict`: `conflict=Some(Clean) text="one\n" fake="one\n"` → `Some(ChangedOnDisk)`, editor `"one\n"` untouched |
| W48-05 | medium | `crates/scode-app/src/state.rs:603` `DocEntry::resync_text(normalized, dominant_eol)`: shared docs get `\n` re-expanded to the decoded text's dominant EOL (Crlf → `\r\n`, Cr → `\r`, Lf/Mixed unchanged); headless docs unchanged (LF mirror, denormalized on save since W40-06). Fed on all four sink paths: `poll.rs:82`, `poll.rs:569`, `gaps.rs:566`, `gaps.rs:755` | `attack_shared_watcher_resync_keeps_editor_crlf_text`: `fake="two\n" text="two\n"`; `attack_shared_reopen_guessed_utf16le_keeps_bytes`: `fake="a\nb\n"` → `fake="two\r\n"`, `fake="a\r\nb\r\n"`, saved bytes == original UTF-16LE+BOM bytes |
| W48-04 | medium | `crates/scode-app/src/project.rs:287-288`: the `!existed` branch takes `eol: decoded.eol, dominant_eol: decoded.dominant_eol` (was hard-coded `Eol::Lf`) | `attack_shared_nonexistent_crlf_open_save_keeps_crlf_bytes`: `eol=Ok(Lf) … bytes_written: 20` (`left: Ok(Lf) right: Ok(Crlf)`; probe `bytes=[…125,10,…] expected=[…125,13,10,…]`) → `eol=Ok(Crlf)`, 22 saved bytes == editor text bytes |
| W48-06 | medium | `crates/scode-app/src/intel.rs:816-856` (detached RO installer thread): after `proj.watcher = Some(watcher)` the thread re-reads the file under the state lock; hash ≠ mirror `disk_hash` → synthetic `Modified`, `NotFound` → `Removed`, queued in `pending_fs_events` (`:849`) before `hub.notify_poll()` | `attack_detached_ro_external_change_surfaces_conflict`: `before=Some(Clean) text="out-edited\n"` (probe `before=Some(Clean) text=""`) → `Some(ChangedOnDisk)` within the 10 s settle |
| W48-07 | medium | `crates/scode-index/src/fff_engine.rs:1037-1053`: both builders add `.git/info/exclude` first (lowest), then `.gitignore`, then `.ignore` (highest); the dir builder reads exclude only at `is_root` | fff unit `attack_list_dir_gitignore_negation_beats_info_exclude`: `root builder ignored deep.txt`; probe `names=["keep.txt"]` → both matchers keep `deep.txt`; probe `names=["deep.txt", "keep.txt"]` |
| W48-08 | low | `crates/scode-lsp/src/client.rs:2207-2210`: `rename`'s internal prepare decodes with `decode_prepare_rename` (`:852`) and propagates its `Err` (keeps `.range`); the hand-decoded `Range`-only path is deleted | probe `prepfalse-rename`, `mode=false` (and `objfalse`): `rename=Err(Parse "rename response: null result") rename_frame_sent=true` → `rename=Err(Lsp "prepareRename: position is not renameable (server returned false)") rename_frame_sent=false`; `mode=true` → `Ok(None)`, frame sent (unchanged) |

W48-02 callers: `crates/scode-app/src/gaps.rs:567-570` (`reopen_with_encoding`) and `:756-759` (backup restore) exit via `?` before
`external_write_observed`/`mark_saved` (`:586-587`, `:771-772`); the watcher callers `poll.rs:83-85`, `:570-572` route the `Err` into the W48-03 branch.

## Verification (final tree)

- `cargo fmt --all -- --check`: exit 0 (an earlier pass found 7 rustfmt hunks in `gaps.rs`, `intel.rs`, `poll.rs`, `project.rs`, `w51_fix_app.rs`; applied, re-check clean).
- `cargo clippy --workspace --all-targets -- -D warnings`: exit 0, 0 warnings, re-run after the last edit (re-checked `scode-app` + `scode-bench`).
- `cargo test -p scode-app -p scode-index -p scode-lsp --all-targets`: **349 passed / 0 failed / 5 ignored** (HEAD 338 + 11 new), exit 0, run twice (second after the last edit).
- `--ignored` (5): 4 passed on the first run; `real_server_rust_analyzer_first_diagnostics` failed once at 4.39 s against its 3 s budget (`crates/scode-lsp/tests/real_server.rs:125`, load) and passed in isolation.
- `conformance_fake_passes` (`tests/w43_shared_doc.rs`): ok.
- W48 probe rebuilt against the final tree (release, 1 m 31 s): **91 PASS / 0 FAIL / 1 INFO** (`FAILURES 0 []`; the audit run was 82/9); `prepfalse-rename` as in W48-08.
- Operation-model fuzz (harness `$HOME/cache/w51-fuzz`, seed 20261215): canonical 17 trials / 578 ops / **0 violations** / 165.8 s; extended trials 17–24: 8 trials / 272 ops / **0 violations** / 83.4 s.
- `cargo test --workspace --no-fail-fast`: **851 passed / 0 failed / 6 ignored** (HEAD 840 + 11 new), exit 0. Run before the last edit (a doc-comment move in `state.rs`); the final tree is covered by the workspace clippy pass and the crate re-run above. First attempt 850/1/6: `w31b_x3_spawned_thread_names_visible_in_comm` (`crates/scode-index/tests/w31b_perf.rs:244`, `fff watch coalescer missing` in the thread list, load) — passed isolated and in the full re-run.

## For the owner

1. W48-01 contract as implemented: shared-open over a headless doc converts in place only when the editor snapshot equals the mirror text; a dirty headless doc or a different editor source is `E_CONFLICT`. State it in the W43 API doc / ADR-0013 (no `docs/` edit made).
2. W48-02: on the API paths (`reopen_with_encoding`, backup restore) a refused resync is the `E_CONFLICT` return value to the editor, not an `AppEvent::Conflict` — the caller is the editor and the doc is dirty by its own typing; only the watcher/settle paths emit `Conflict{ChangedOnDisk}`. Amend the w29-uiready §3 wording if it requires the event on every path.
3. W48-05 is the brief's re-expansion option: a mixed-EOL file reaches the editor with its dominant EOL on every line (what `save` writes anyway); a raw-text decode path would keep mixed endings in the editor.
4. W48-06: a write landing between `Watcher::new` and the reconciliation read can produce both a watcher event and the synthetic one; the second pass takes the hash-equal no-op branch.
5. `research/briefs/W51-fix-app.md` (identical at `feat/root-core` 9c12d55) is 24 lines: no Environment/Verify/Deliver sections and no `hc send` line; the DONE line follows `research/briefs/W50-fix-coords.md`.
