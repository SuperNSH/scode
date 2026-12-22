# W41 — EditorDocument spike in the nsh fork (ADR-0013)

| | |
|---|---|
| Task | w41-nsh-document |
| Fork / branch | `$HOME/cache/nsh-fork`, `scode/shared-document` |
| Commits | `f7aac40` EditBatch, `63adc02` EditorDocument, `390e80a` shared Arc<str> (3) |
| Baseline | upstream `d972f1e` in `$HOME/cache/w41-base` (own target dir) |
| Build | release, LTO off, codegen-units 16, jobs 4; identical both sides |
| Driver | probes/w41-nsh/w41-replay.rs through the mounted controller; fixtures in $HOME/cache/w41-fixtures |
| Load caveat | sibling load 2.5-8.7 during runs; p95 above load 3 is untrusted, CPU is process time under contention. 1 run per cell. Full logs: probes/w41-nsh/results/ |

## What landed

1. `f7aac40` editor: mutation-site EditBatch. `EditBatch`/`EditChange` `buffer.rs:57,74`; listener type `buffer.rs:102`; captured in `edit/undo/redo/reset` (buffer.rs:338 publish), only when a consumer exists. Rust-only `EditorApi::on_edit_batch/remove_edit_batch_listener/document_id` (mod.rs:896,925,937). No JS, no flatten.
2. `63adc02` editor: EditorDocument handle. `EditorDocument` mod.rs:827, via `EditorApi::document` (mod.rs:944); Buffer saved/dirty (buffer.rs:307,314). Cloneable handles share the one buffer, undo history, revisions and consumers; each Editor keeps its own State/signals (selection, scroll, folds, wrap, IME).
3. `390e80a` editor: one lazily materialized Arc<str> per content version. `Buffer::text_shared` buffer.rs:265, dropped on every accepted edit (buffer.rs:276); shared by `report_text` (controller.rs:1684, gated on `cx.has_listeners()` controller.rs:1685) and the sink accessibility binding (view.rs:1735). Layout-only text_rev bumps reuse the same Arc (ptr-eq test).
4. Step 3 snapshot in nsh-core: not implemented. Exact design + first-patch sketch: probes/w41-nsh/step3-snapshot-sketch.md.

## Measurement (10 MiB/64 B headline, CPU s per 1,000 edits, median of first/mid/last, 400 edits/cell)

| mode | before | after |
|---|---|---|
| 0 none | 36.73 | 15.00 |
| 1 selection listener | 35.25 | 20.77 |
| 2 onChange | 35.00 | 19.32 |
| 3 controlled | 42.08 | 25.38 |

Mode 2 mid cell: 42.30 -> 25.25. Before-run load 4.7-8.7 vs after 2.5-3.0, so treat ratios as upper bounds; direction is uniform in all 12 cells and in specials. Specials at 10 MiB/64 B (mode 2, ms): 1 MiB paste 134->112, newline 37->23, same-length replace 29->11, 1,000 cursors type+undo 118->67.

Sizes (mode 2, mid, CPU s/1,000; p50 ms): 128 KiB/64 B 5.33->4.63 (4.61->3.32); 1 MiB/64 B 8.80->8.95 (5.23->4.32, p95 noise under load); 10 MiB/1024 B 38.13->28.75 (19.70->15.67); 10 MiB single line 587->611 (294->321, no change). Tabs: 100 x 1 MiB, 4 edits each, median CPU 15.0->17.5 s/1,000 and RSS 217->169 MB (same-process order confounds RSS; 4-edit cells are mount-dominated) — no reliable win claimed.

Flatten accounting (mechanism, from code): before, every accepted revision flattened the rope twice at 10 MiB (report_text in all modes incl. no-listener, plus the accessibility binding). After: mode 0 = accessibility only; modes 1-3 = one shared materialization. acc_bytes/edit stays 10 MiB because the accessibility contract still sends the full text (step 3 owns that). Ignored benches ran both sides (bench_large_text, bench_highlight_200k; logs in results/) — single runs under load, no reliable delta claimed.

Highest remaining cost: nsh-base DisplayMap/row layout — the 10 MiB single-line case (~300 ms/edit, unchanged) and most of the remaining ~10 ms/edit at 10 MiB/64 B. Owner: nsh-base, not text materialization.

## Compatibility (all on the patched build)

- Buffer unit tests 34 pass, incl. new: batches apply in order with chained revisions; undo/redo/set_text batches; CRLF normalized out, Arabic + ZWJ-family grapheme boundaries intact; unchanged edits publish nothing; removal stops delivery; 1,000 cursors = one batch, one undo; saved/dirty; text_shared once per version, released on edit.
- Mounted: edits_publish_batches_to_native_consumers (typing+paste+undo), two_document_handles_share_one_undo_history, typing-reports-text, controlled-value replaces, testing_value_reads_the_document (accessibility full-value fallback) — pass.
- Full suites: nsh-base lib editor:: 733 pass; integration editor:: 463 pass (IME commit, multi-cursor, CRLF, find/folds/diagnostics regressions included; no new batch->find interplay test, batches are notification-only). Clippy lib clean after one fix in 390e80a.

## API as implemented

````rust
pub struct EditChange { pub start_byte: usize, pub end_byte_exclusive: usize, pub inserted_utf8: String }
pub struct EditBatch { pub document_id: u64, pub base_revision: u64, pub new_revision: u64, pub changes: Vec<EditChange> }
pub type EditBatchListener = Box<dyn Fn(&EditBatch) + Send>;
impl EditorApi { pub fn on_edit_batch(&self, l: EditBatchListener) -> u64; pub fn remove_edit_batch_listener(&self, id: u64); pub fn document_id(&self) -> u64; pub fn document(&self) -> EditorDocument; }
impl EditorDocument { pub fn id(&self) -> u64; pub fn revision(&self) -> u64; pub fn saved_revision(&self) -> u64; pub fn is_dirty(&self) -> bool; pub fn mark_saved(&self); pub fn text(&self) -> String; pub fn edit(&self, edits: Vec<EditorEdit>); pub fn undo(&self); pub fn redo(&self); pub fn can_undo(&self) -> bool; pub fn can_redo(&self) -> bool; pub fn on_edit_batch(&self, l: EditBatchListener) -> u64; pub fn remove_edit_batch_listener(&self, id: u64); }
````

Batch semantics: apply changes in order against the text at base_revision to reach new_revision; a consumer with a revision gap must resync from a snapshot. Consumers run on the editing thread and must not edit the document synchronously. EditorRef::value(), onChange and the value prop are unchanged.

## For the owner

- Fork hosting: branch scode/shared-document carries 3 commits; export at research/probes/w41-nsh/patches/ (format-patch from d972f1e), replay driver + fixtures script + full result logs alongside. Pin the fork commit in Supercode fetch-nsh per ADR-0013 when adopting.
- Upstream split: commit 1 standalone; commit 2 depends on 1; commit 3 depends on 1 (touches report_text/view binding). All are nsh-base only; no core/platform changes, so no compat cases needed beyond the tests above.
- Dirty semantics: revision != saved_revision, so undoing back to the saved text still reads dirty until saved again (documented on Buffer::is_dirty).

## Not shipped

- Step 3 immutable snapshot through the mount boundary (design + sketch in probes; macOS SinkText full fallback unchanged).
- A second mounted Editor view attaching to an existing document via prop (split pane at the view layer): handles share the buffer today; per-view State separation is the remaining refactor.
- Per-event listener query in nsh-core: report_text gate uses any-event has_listeners, so a selection-only listener still counts as a client (brief §1).
- Separate content/layout revision signals: the version-keyed Arc<str> cache gives the no-rebuild-on-layout-change property without splitting text_rev.
