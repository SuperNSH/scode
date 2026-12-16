# W43 — `w43-shared-doc-app`: `scode-app` consumes a shared document (ADR-0013 core side)

| | |
|---|---|
| Status | DONE |
| Owner | w43-shared-doc-app agent (orchestrator t5g) |
| Last updated | 2026-12-16 |
| Depends on | `docs/adr/0013-shared-editor-document.md`, `research/notes/w41-nsh-document.md`, `research/notes/w42-docsource-proto.md`, `research/notes/w42-bench-replay.md` |

## API as implemented

- `DocumentRef::{Headless(Box<ShadowDoc>), Shared(Box<SharedDocument>)}` + `DocEntry.doc` (`crates/scode-app/src/state.rs:251`); every former `entry.shadow` use goes through `revision/is_dirty/pending/text/snapshot/len_*/byte_to_utf16/utf16_to_byte/byte_to_line_col*/line_col_to_*/utf16_to_line_col/line_text/mark_saved/observe/resync` (`state.rs:251-540`), headless delegating to `ShadowDoc` unchanged. `coords()` is the snapshot: shared conversions delegate to `TextSnapshot` coords, headless to `ShadowDoc` coords.
- `SharedDocument { source, sink, pending: Arc<Mutex<VecDeque<EditBatch>>>, _subscription, last_seen, base_snapshot }` (`state.rs:137`): callback (editing thread) only clones the batch into `pending`; subscription kept alive; `last_seen`/`base_snapshot` are the drain cursor (see below).
- `App::open_document_shared(project, path, opts, source, sink)` (`project.rs:1638`, inner `project.rs:204`): adopts `source.id()` as `DocId` when it fits `u32` and is unused (else app-assigned), subscribes before returning, snapshot text is the open read; `document_edited` on shared returns `E_CONFLICT "document is editor-shared; edits arrive as batches"` (`state.rs` observe arm, via `project.rs:1684`).
- Sink type deviation (necessary): `SharedSink = Arc<Mutex<dyn DocumentSink + Send>>` (`state.rs:135`) because `DocumentSink::edit(&mut self)` cannot be invoked through `Arc<dyn DocumentSink>`.
- Programmatic edits: `apply_edits_locked` shared branch (`shared.rs:562`) converts UTF-16 edits against the live snapshot to a sequential-byte `EditBatch`, `sink.edit` validates before mutating, then syntax/LSP/file-state update immediately; public `apply_edits`/`replace_in_document`/`set_eol`/`format_document`/`apply_code_action` return empty for shared docs (editor updates itself). Internal locked callers keep the converted edits for plan rollback (`RenameReport.open_edits`).
- `scode-proto`: one added default method `DocumentSource::note_saved` (`crates/scode-proto/src/document.rs:385`, default no-op; owners of saved state override) — the only proto change. Named `note_saved`, not `mark_saved`, because a `mark_saved` trait method shadows `ShadowDoc`'s inherent one at call sites (verified: scode-doc `saved_tracking` broke under that name).
- Conformance + fake: `scode_app::testing::{ShadowFakeDocument, shadow_fake_pair, document_source_conformance}` (`crates/scode-app/src/testing.rs:13,133,200`, `#[doc(hidden)]`).

## Ingestion design

`drain_shared_doc_locked` (`shared.rs:423`) runs at `doc_locked`, `poll_events` (all docs), and the doc-touching public entry points (`document(s)`, `document_text`, save/save_as, conversions, find/search dirty snapshots, `lsp_for`, diagnostics, code-action apply, close; plain getters like `palette`/`trust_state` do not drain). Per drain window: pop the queue, compose all contiguous batches over the cached base snapshot into net base-relative byte edits (segment model, `shared.rs:267`), then one syntax `Document::edited` (sequential `InputEdit`s, points from base snapshot `line_col_byte`), one LSP `DocDelta` (UTF-16 via base snapshot, `from=last_seen`), `file_state.type_edit()` per batch, `syntax_stale=true`. Drain-per-keystroke (the normal cadence) is exactly one batch per window. Own sink edits update `last_seen`/base immediately and their queued echo batches are skipped (`new_revision <= start_rev`). Revision gap (non-contiguous batch, batch error, missing base snapshot, or source ahead with empty queue): logged via `eprintln!` (no `Notice` variant exists in `AppEvent`) and full resync — fresh syntax open + LSP close/open/realign from the current snapshot (`shared.rs:351`). Dirty is always `source.is_dirty()`; the drain never calls `text()`/`observe` (session writes stay on the existing tab-state cadence, as on the echo path).

## Tests

| Suite | Result |
|---|---|
| `cargo test -p scode-app --all-targets` | pass (lib 17, app 62, w31b 9, w31_perf 1, w32_gaps 14, w32_intel 23, w43 9, w44 13; 2 ignored in normal run) |
| `cargo test -p scode-app --all-targets -- --ignored` | pass (real_server 1, w32_gaps ignored 1) |
| W43 acceptance (`tests/w43_shared_doc.rs` + `shared::tests`) | 10 pass: conformance (CJK/emoji/CRLF snapshots, contiguity, validate-before-mutate, dirty/note_saved, unsubscribe), typing+syntax, `document_edited` conflict, sink apply + empty return + invalid-edit unchanged, thread-driven editor (100 batches), save/dirty, mock `didChange`, counting-allocator (1000 batches, 256 KiB doc: 0 allocs ≥1 KiB on drain), revision-gap resync |
| Operation-model fuzz (scratch harness repointed to this tree, seed 20261215) | 17 trials / 578 ops, 0 violations, 164.6 s |
| `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check` | pass |
| `cargo test --workspace --no-fail-fast` | 822 passed / 0 failed / 6 ignored (one earlier run hit the documented `w18_m2` watcher load flake, passes isolated and in app-only runs) |

## Bench (`--release --scenario typing_replay --scenario typing_replay_shared`, loadavg 4.4 at start)

Method: `typing_replay_shared` (`crates/scode-bench/src/scenarios.rs:1703`): fake source publishes insert/backspace at UTF-16 col 7 (rows 0/mid/last, untimed), timed segment = `poll_events` drain (syntax + mock-LSP `didChange` forward; mock must record `didOpen`/`didChange`). CPU = `getrusage` user+sys per 1000 edits; full-text = large alloc bytes (≥1024 B, align ≤1) per revision.

| Fixture | Path | CPU ms/1000 | Full-text B/rev | Flatten/rev |
|---|---|---:|---:|---:|
| 10 MiB/64 B row 0 | echo | 1694 | 10485760 | 1 |
| 10 MiB/64 B row 0 | delta | 1.6 | 0 | 0 |
| 10 MiB/64 B row 0 | shared | 1890 | 1536 | 0 |
| 10 MiB/64 B mid | shared | 1891 | 1536 | 0 |
| 10 MiB/1024 B row 0 | shared | 737 | 1536 | 0 |
| 10 MiB single line | shared | 663 | 1536 | 0 |
| 1 MiB/64 B row 0 | shared | 236 | 1536 | 0 |
| 128 KiB/64 B row 0 | shared | 75 | 1929 | 0 |

Attribution (verified by a throwaway 1 MiB diagnostic, debug build): untrusted drain 136 µs/edit vs trusted-mock 16484 µs/edit — the shared row's CPU is dominated by the pre-existing LSP sync mirror rebuild (`DocCoords::from_rope` full-rope scan per delta in `scode-lsp` sync, paid identically on the headless echo path through the app; the doc-only delta/echo rows exclude it). Shared-specific ingestion (segments, snapshot coords, syntax `edited`) is the untrusted figure. The ADR-0013 metric — full-text bytes/flatten per revision on the typing path — is 1536 B / 0 shared vs 10485760 B / 1 echo.

## Headless-unchanged evidence

Full existing `scode-app` suite (above) passes unchanged, including the W14 incremental-syntax oracle fuzz and all mock/diagnostic flows; `DocumentRef::Headless` delegates to the same `ShadowDoc` calls as before at every former `entry.shadow` site. `reload_document`/`revert_document` still recreate a headless entry from disk (a shared doc loses sharing there — bridge must re-attach, below).

## For the bridge

In `ext/scode-native`, implement `DocumentSource`/`DocumentSink` over the fork's `EditorDocument` (W41): `id/revision` from the handle; `snapshot()` = a `TextSnapshotBackend` over an immutable rope snapshot (UTF-16 length + byte↔UTF-16 + line/col from the rope, `text()` only as the explicit fallback); `subscribe` = `EditorDocument::on_edit_batch` forwarding `EditBatch` verbatim (keep the registration id in the `Subscription`); sink `edit` = convert byte changes to `EditorDocument::edit` calls (validate-before-mutate is the sink's contract — reject stale `base_revision` with `E_CONFLICT`); override `note_saved` with `EditorDocument::mark_saved` (W41 fork API). Then call `open_document_shared(project, path, &opts, Arc::new(source), Arc::new(Mutex::new(sink)))`, stop calling `document_edited` for that file, and run `document_source_conformance` against the nsh implementation in UI-stage tests. After an app-side `reload_document`, re-attach with a fresh `open_document_shared` (the old handle is invalid).

## For the owner

1. LSP sync cost: `DocCoords::from_rope` rescans the whole rope per `didChange` — at 10 MiB/64 B this, not shared ingestion, sets the shared CPU row. Worth a follow-up in `scode-lsp` sync (incremental coords) before gating any ADR-0013 CPU budget. — DECIDE
2. Syntax points for shared edits derive from snapshot `line_col_byte` (`\r\n`/`\r`-aware), while tree-sitter points count `\n` only; identical for LF-normalised editor text (the nsh case), divergent only for `\r`-only content in `edited()` points until the next reparse. — DECIDE if CR-only shared docs must be supported
3. `RenameReport.open_edits` still carries the internally converted edits for shared docs (needed for plan rollback); the bridge must ignore them for shared documents (public apply/format/code-action returns are already empty). — DECIDE whether to split the report type in the UI stage