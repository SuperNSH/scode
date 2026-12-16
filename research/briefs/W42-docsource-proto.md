# W42 — `w42-docsource-proto`: the document-source abstraction in `scode-proto` (+ `ShadowDoc` impl in `scode-doc`)

| | |
|---|---|
| Status | active |
| Owner | orchestrator (t5g) |
| Last updated | 2026-12-16 |
| Depends on | `docs/adr/0013-shared-editor-document.md`, `research/supercode-optimizations-brief.md` §2–§3, `research/notes/W42-bridge-plan.md` §3, `crates/scode-proto/src/**`, `crates/scode-doc/src/shadow.rs`, `research/probes/w41-nsh/` (the spike's `EditBatch`/`EditorDocument` API if already exported) |

## Goal
Prepare the cores for ADR-0013 without touching `scode-app` (that wiring is W43): define, in `scode-proto`,
the nsh-free abstraction a shared editor document implements, and prove it with the headless implementation.

1. `scode_proto::EditBatch { document_id: u64, base_revision: u64, new_revision: u64, changes:
   SmallVec<[ByteChange; 4]> }` with `ByteChange { start_byte, end_byte_exclusive, inserted: Box<str> }`
   (UTF-8 inserted text; ordered; applied against each preceding result) — serde DTO, crossable per
   `research/notes/w29-bind.md` §3 (named fields, numbers, strings).
2. `scode_proto::TextSnapshot` (immutable, revisioned): `revision()`, `len_utf8()`, `len_utf16()`,
   `byte_to_utf16(offset) -> ScodeResult<u32>`, `utf16_to_byte(u32)`, `line_col_byte(offset)`,
   `text() -> &str` **only as the explicit full-value fallback** (documented: never call on the typing path);
   cheap to clone (`Arc`).
3. `scode_proto::DocumentSource` trait: `id()`, `revision()`, `snapshot() -> TextSnapshot`,
   `subscribe(Box<dyn Fn(&EditBatch) + Send + Sync>) -> Subscription` (unsubscribe on drop), `is_dirty()`,
   `saved_revision()`; plus `DocumentSink` for the edit direction: `edit(&mut self, batch) -> ScodeResult<()>`
   (validate-before-mutate, revision check) — keep it minimal; everything else stays on `scode-app`.
4. `impl DocumentSource for scode_doc::ShadowDoc` (headless): the snapshot is the rope snapshot (no
   `to_string()`), the subscription fires from `apply_local`/`apply_edits` with byte changes captured at the
   mutation site; keep `observe()` (whole-value diff) for the echo path.
5. Differential tests: for random edit sequences (proptest, ≥ 5 000 cases incl. CJK/emoji/CRLF), the
   `TextSnapshot` conversions equal `scode_doc::coords` results; an `EditBatch` applied through
   `DocumentSink::edit` yields the same rope as `apply_edits`; subscribers see exactly one batch per accepted
   revision with contiguous revisions. Allocation test: `snapshot()` is 0 allocs after the first; conversions
   0 allocs.

## Rules
Worktree `/home/thragg/nsh/scode-wt-w42-docsource-proto` on `opt/w42-docsource-proto`. Scope: `crates/scode-proto/**`,
`crates/scode-doc/**`, `research/notes/w42-docsource-proto.md`. `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`,
`ScodeResult<T>`, no panics on public input, no new dependencies. `--release` for numbers; `CARGO_TARGET_DIR=$HOME/cache/w42-docsource-proto-target`,
`TMPDIR=$HOME/cache/tmp`, `CARGO_BUILD_JOBS=4`; never two cargo builds at once; no subagents; never `/tmp`.
Re-verify: `cargo test -p scode-proto -p scode-doc --all-targets`, the text-oracle differential fuzz (≥ 60 s),
`cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`, `cargo test --workspace --no-fail-fast`
(expect 777 + new, 0 failed). Red-first where behaviour changes. Report `research/notes/w42-docsource-proto.md`
(≤ 70 lines: API as implemented with file:line, test table, numbers, "For W43" — exactly how `scode-app` should
consume it, "For the owner"). Commits `feat(scode-proto,scode-doc): …` + `docs(notes): …`. Finish with exactly
`hc send t5g 'w42-docsource-proto: DONE <n_items>/5 <headline>'` — then stop.
