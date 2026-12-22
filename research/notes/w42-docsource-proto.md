# W42 — `w42-docsource-proto`: document-source abstraction in `scode-proto` + `ShadowDoc` impl

| | |
|---|---|
| Status | DONE |
| Owner | w42-docsource-proto agent (orchestrator t5g) |
| Last updated | 2026-12-16 |
| Depends on | `docs/adr/0013-shared-editor-document.md`, `research/notes/W42-bridge-plan.md` §3, `research/notes/w29-bind.md` §3 |

## API as implemented

- `EditBatch { document_id: u64, base_revision: u64, new_revision: u64, changes: SmallVec<[ByteChange; 4]> }` and `ByteChange { start_byte, end_byte_exclusive, inserted: Box<str> }` — serde DTO (named fields/numbers/strings), changes ordered and sequential (each against the preceding result); `EditBatch::validate` enforces +1 revision for effective batches (`crates/scode-proto/src/document.rs:19,135`).
- `TextSnapshot` (clone = `Arc` backend): `document_id()`, `revision() -> Revision`, `len_utf8()`, `len_utf16()`, `byte_to_utf16(u32)`, `utf16_to_byte(u32)`, `line_col_byte(u32) -> LineColByte` (+ `byte_to_line_col_byte` alias), `text() -> &str` as the documented full-value fallback (`document.rs:204,232`).
- `TextSnapshotBackend: Send + Sync` is the implementor side of a snapshot (one per document version); `scode-proto` stays rope-free.
- `DocumentSource: Send + Sync { id() -> u64, revision(), snapshot(), subscribe(Box<dyn Fn(&EditBatch) + Send + Sync>) -> Subscription, is_dirty(), saved_revision() }` and `DocumentSink { edit(&mut self, EditBatch) -> ScodeResult<()> }`, validate-before-mutate with document/base/+1 checks (`document.rs:366,385`).
- `Subscription`: unsubscribe on drop or explicit `unsubscribe()`, exactly once (`document.rs:328`).
- `ShadowDoc: DocumentSource`: snapshot backend wraps the existing `DocSnapshot` rope (no `to_string()`; full text materializes once per backend in `text()`), cached per revision in a `OnceLock` cleared by `finish_edit_metadata` (`crates/scode-doc/src/shadow.rs:187,1738`).
- Publishing: `apply_local`, `observe`/`drain` (both diff paths) and `resync` publish exactly one batch per accepted revision after the history push; pre-edit byte edits convert to sequential changes with a running shift (`shadow.rs:164,1089`); `observe()` echo hits publish nothing.
- `ShadowDoc: DocumentSink::edit`: validates sequentially on a cloned rope, tracks original/inserted segments to derive the net pre-edit `DocDelta` for history, records the pending echo like `apply_local`, then publishes the accepted batch (`shadow.rs:123,1787`).

## Tests

| Suite | Cases | Result |
|---|---|---|
| `cargo test -p scode-proto -p scode-doc --all-targets` | proto lib 49 (5 new), proto_props 16, doc lib 37, docsource_props 6 (3 unit-style + alloc), docsync_props 14, coords 8, diff 15, w30 6 | pass |
| `docsource_differential` proptest (`crates/scode-doc/tests/docsource_props.rs`, `with_cases(5000)`) | snapshot conversions vs `scode_doc::coords` on every char boundary; 2-change sequential batches via `DocumentSink::edit` vs two `apply_local` calls vs naive `String` model; subscriber contiguity; `delta_since` reconstruction | pass |
| Extended fuzz | docsource differential ×3 runs (15 000 fresh cases) in 65 s + w30 text-oracle differential in suite | pass |
| `cargo clippy --workspace --all-targets -- -D warnings` | — | pass |
| `cargo fmt --all -- --check` | — | pass |
| `cargo test --workspace --no-fail-fast` | 788 passed (777 baseline + 11 new), 0 failed | pass |

## Numbers

- Allocation (counting-allocator test, warm cache): `snapshot()` 200 calls = 0 allocs / 0 bytes; `byte_to_utf16`/`utf16_to_byte`/`line_col_byte` over every char boundary ×50 = 0 allocs / 0 bytes after warmup (`docsource_props.rs` `snapshot_and_conversions_allocate_zero_after_warmup`).
- Differential fuzz wall time: 3 × 5000 cases = 65 s (debug binary, incl. per-step invariant checks); total differential cases run this session ≥ 20 000. Release (`--release --test docsource_props`): 6/6 pass, 5000-case differential in 0.80 s, allocation asserts hold.

## For W43

- Hold `Arc<dyn DocumentSource>` per document; read via `snapshot()` (never `text()` on typing paths), subscribe once per consumer and keep the `Subscription` alive in the document entry.
- Feed `scode-app` ingest (syntax/file-state/LSP delta) from the subscription callback instead of `document_edited`/`observe` diffs; keep `observe()` only for the interim echo path in headless contexts.
- Route programmatic edits through `DocumentSink::edit` with `base_revision` = current revision and `new_revision` = base+1; on `E_CONFLICT` resnapshot and rebuild the batch.
- The native `EditorDocumentSource` should implement `TextSnapshotBackend` over its rope snapshot and reuse this `EditBatch` verbatim for the bridge DTO.

## For the owner

- One judgement call: sequential (not base-relative) change coordinates in `EditBatch`, per the brief's "applied against each preceding result"; conversion to/from the base-relative `ByteEdit`/`DocDelta` form happens at the `ShadowDoc` boundary only.
- `scode-app` is untouched (W43 scope); `ShadowDoc` remains the headless implementation per ADR-0013.