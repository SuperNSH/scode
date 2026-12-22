# W43 — `w43-shared-doc-app`: `scode-app` consumes a shared document (ADR-0013 core side)

| | |
|---|---|
| Status | active |
| Owner | orchestrator (t5g) |
| Last updated | 2026-12-16 |
| Depends on | `docs/adr/0013-shared-editor-document.md`, `research/notes/w41-nsh-document.md` (the fork's API), `research/notes/w42-docsource-proto.md` (the abstraction: `DocumentSource`, `DocumentSink`, `EditBatch`, `TextSnapshot`), `research/notes/W42-bridge-plan.md` §3, `research/notes/w42-bench-replay.md` (echo 1668 ms vs delta 1.8 ms per 1000 edits at 10 MiB), `crates/scode-app/src/**`, `research/notes/w29-uiready.md` §3–§5 |

## Goal
Today `DocEntry` holds a `ShadowDoc` and the bridge feeds it the whole value per keystroke (`document_edited`).
Make the app able to run on a **shared document** instead: the editor's own rope, read through
`scode_proto::DocumentSource` snapshots and kept in sync through `EditBatch`es published at the mutation site.
Headless mode (every existing test, the D1 script) must stay byte-for-byte unchanged in behaviour.

1. **Document reference.** `DocEntry.doc: DocumentRef` where `DocumentRef` is `Headless(ShadowDoc)` or
   `Shared(SharedDocument)`; `SharedDocument { source: Arc<dyn DocumentSource>, sink: Arc<dyn DocumentSink>,
   pending: Mutex<VecDeque<EditBatch>> }`. Every existing use of `entry.shadow` goes through `DocumentRef`
   methods (`snapshot()`, `revision()`, `is_dirty()`, `text()` for explicit full reads, `coords()` for UTF-16
   conversions) with the headless arm delegating to `ShadowDoc` exactly as today.
2. **Attach API.** `App::open_document_shared(project, path, OpenOpts, source: Arc<dyn DocumentSource>, sink:
   Arc<dyn DocumentSink>) -> ScodeResult<DocHandle>` (the bridge calls it when an `EditorDocument` backs the
   file); the app subscribes to the source's batches at open. `document_edited` on a shared doc →
   `Err(E_CONFLICT, "document is editor-shared; edits arrive as batches")`.
3. **Batch ingestion.** The subscription callback runs on the editing thread: it only pushes into `pending`
   (lock-free or mutex, no app lock). The next app call (any public fn) and `poll_events` drain `pending` in
   order and apply each batch exactly as the echo path applies a delta today: syntax incremental reparse
   (`Document::edited` with the byte ranges), LSP `did_change` (convert `EditBatch` to the sync crate's delta:
   UTF-16 ranges via the snapshot's coords), find/folds cache invalidation by revision, dirty state from
   `source.is_dirty()`, session persist cadence. A revision gap (batch.base_revision != last seen) → resync from
   the snapshot (full LSP text sync + full reparse), recorded as a `Notice`-type event if one exists, else logged.
4. **Edit direction.** `apply_edits`/code-action edits on a shared doc go through `sink.edit(batch)`
   (validate-before-mutate; convert UTF-16 edits to byte changes against the snapshot) and return an empty edit
   list (the editor view updates itself from the shared buffer — document this in the doc comment). Rename
   rollback/inverse edits likewise.
5. **No echo, no full text on the typing path.** `document_text` is the only full read; `highlight`/`folds_in`/
   `bracket_at` work on byte ranges through the snapshot; `find_in_document` may materialize the snapshot text
   (explicit consumer; not on the typing path). Add a counting-allocator test: 1000 batches through a shared
   doc produce 0 allocations ≥ 1 KiB of text on the ingestion path (excluding LSP payload building).
6. **Conformance suite for implementors.** `scode_app::testing::document_source_conformance(source_factory)`
   — a public test helper (feature-gated or `#[doc(hidden)]`) any `DocumentSource`/`DocumentSink` implementation
   must pass: snapshot conversions vs `scode-doc` coords on CJK/emoji/CRLF, batch revisions contiguous,
   `sink.edit` validate-before-mutate, `is_dirty`/`saved_revision` semantics. The bridge's nsh implementation
   (UI stage) runs it; here a `ShadowDoc`-backed fake source runs it and a thread-driven "editor" simulates typing.
7. **Bench.** Add to `scode-bench` a `typing_replay_shared` row set: a fake source publishing 500
   insert/backspace pairs at first/mid/last row per fixture size, app ingesting (syntax + LSP didChange with the
   mock server); report CPU per 1 000 edits and full-text bytes per revision next to the echo (1668 ms) and
   delta (1.8 ms) rows.

## Rules
Worktree `/home/thragg/nsh/scode-wt-w43-shared-doc-app` on `opt/w43-shared-doc-app`. Scope: `crates/scode-app/**`,
`crates/scode-proto/**` (only if the W42 abstraction needs a method; document it), `crates/scode-bench/**` (the new
rows), `research/notes/w43-shared-doc-app.md`. `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`,
`ScodeResult<T>`, no panics on public input, no new dependencies, Editor-ownership invariant (the app never edits
a buffer except through `DocumentSink::edit`), staleness by `(DocHandle, Revision)`, trust checked live.
Red-first where behaviour changes (the shared path is new: acceptance tests first; the headless path must show
**zero** diff in behaviour — run the whole existing suite unchanged). Re-verify: `cargo test -p scode-app
--all-targets` (+ `--ignored`), the app operation-model fuzz (≥ 120 s), `cargo clippy --workspace --all-targets
-- -D warnings`, `cargo fmt --all -- --check`, `cargo test --workspace --no-fail-fast` (expect 811+ / 0 failed).
`--release` for numbers. Memory rule: before every cargo invocation check `free -m` and wait (10 s steps, up to
10 min) until ≥ 3 GiB are available, then build with `CARGO_BUILD_JOBS=3`; never two cargo builds at once; never
`/tmp`; no subagents. `CARGO_TARGET_DIR=$HOME/cache/w43-shared-doc-app-target`, `TMPDIR=$HOME/cache/tmp`.
Report `research/notes/w43-shared-doc-app.md` (≤ 90 lines): API as implemented (file:line), ingestion design,
test table, bench table with units/load, headless-unchanged evidence, "For the bridge" (exactly how
`ext/scode-native` implements `DocumentSource` over `EditorDocument` and calls `open_document_shared`),
"For the owner". Commits `feat(scode-app): …` + `docs(notes): …`. Finish with exactly
`hc send t5g 'w43-shared-doc-app: DONE <n_items>/7 <headline: CPU per 1000 edits shared vs echo at 10 MiB/64B>'` — then stop.
