# Brief W1-doc — Implement `crates/scode-doc` (Shadow Document, Rope Mirror, Diff, Coords, DocSync)

Repository: `/home/thragg/nsh/scode` (branch `feat/root-core`).
Scope: **ONLY `crates/scode-doc/`**. Do NOT touch root `Cargo.toml`, `crates/scode-proto/`, `crates/scode-bench/`, `docs/`, `references/`, or git state.

## Required reading
- `AGENTS.md`
- `crates/scode-proto/src/lib.rs` (and its submodules, for exact types & constructors!)
- `docs/prd/030-architecture.md` (§3–§5, §7)
- `docs/prd/040-editor-substrate.md` (§5, §7, §9, §11)
- `docs/adr/0011-rust-core-crates.md`
- `specs/tla/DocSync.tla` and `specs/tla/README.md`
- `references/helix/helix-core/src/diff.rs` (pattern for `imara-diff` + `ropey::RopeSlice`)
- `references/nsh/crates/nsh-base/src/editor/buffer.rs` lines 1–120 (NSH line-break semantics)

## Hard constraints
- `#![forbid(unsafe_code)]` and `#![deny(missing_docs)]` in `crates/scode-doc/src/lib.rs`.
- NO `tokio`, NO `tree-sitter`, NO `nsh`, NO `serde_json` in dependencies or public API (`cargo tree -p scode-doc | grep -E 'nsh|tree-sitter|tokio|serde_json'` MUST be empty!).
- Use ONLY the workspace dependencies already in `crates/scode-doc/Cargo.toml`: `scode-proto`, `ropey = "=1.6.1"`, `imara-diff = "=0.2.0"`, `memchr = "=2.8.4"`, `smallvec`. (Dev-deps: `proptest`, `divan`).
- Every public API returns `ScodeResult<T>` on invalid inputs — NEVER panic on out-of-bounds offsets, non-char boundaries, surrogate splits, or inverted ranges!

## Architecture & Modules (`crates/scode-doc/src/`)

### 1. `hash.rs` — Fast pure-safe 64-bit content & block hashing
- Zero external dependencies, `#![forbid(unsafe_code)]`.
- Fast deterministic 64-bit streaming hasher (`FastHasher64`, e.g., WyHash / FxHash / Sip-free avalanche mix processing 8-byte `u64::from_le_bytes` chunks) with:
  - `hash_bytes(bytes: &[u8]) -> u64`
  - `hash_rope(rope: &Rope) -> u64` (iterates `rope.chunks()`, feeding slices with zero copies!)
  - `hash_rope_range(rope: &Rope, byte_range: Range<usize>) -> u64`
- Block index for large files (`BlockHashIndex`):
  - Line-aligned blocks targeting `block_size_bytes` (default 16 KiB) storing `(start_byte: u32, end_byte: u32, hash: u64)` per block.
  - Built incrementally or on demand when doc exceeds `diff_byte_cap` (256 KiB).

### 2. `coords.rs` — UTF-8 byte ↔ char ↔ UTF-16 ↔ `(line, col_utf16)` / `(line, col_byte)`
- Must match NSH Editor & LSP coordinate conventions:
  - Lines are 0-based; `LineCol { line, column_utf16 }` has 0-based UTF-16 code-unit columns.
  - `LineColByte { line, column_byte }` has 0-based UTF-8 byte columns.
  - Line break handling: `\n`, `\r\n`, `\r` (matches `ropey` `cr_lines` feature). Also detect exotic Unicode line breaks (`\u{0B}`, `\u{0C}`, `\u{85}`, `\u{2028}`, `\u{2029}`) just like `nsh-base/src/editor/buffer.rs`: track `exotic_breaks: usize`, and if any are present (in case Cargo feature unification enables `unicode_lines`), fall back to an explicit `\n`/`\r\n`/`\r` line-start table so line indices never drift!
- Pure-safe fast helpers on `&str` / `&[u8]`:
  - `utf16_len_str(s: &str) -> usize` (branchless ASCII fast path + vectorized byte count: lead bytes + 4-byte UTF-8 leads)
  - `is_ascii_fast(bytes: &[u8]) -> bool`
  - `byte_to_utf16_in_str(s: &str, byte_offset: usize) -> ScodeResult<usize>`
  - `utf16_to_byte_in_str(s: &str, utf16_offset: usize) -> ScodeResult<usize>` (returns `Err(E_PARSE)` if offset splits a surrogate pair or is out of bounds, plus a clamping variant `utf16_to_byte_clamped` if needed)
- Rope conversion functions (accepting `rope: &Rope`, `is_ascii: bool`, plus `DocCoords` helper struct or methods on `ShadowDoc` / `DocSnapshot`):
  - `byte_to_utf16(&self, byte_offset: u32) -> ScodeResult<u32>` (O(1) when `is_ascii`!)
  - `utf16_to_byte(&self, utf16_offset: u32) -> ScodeResult<u32>` (O(1) when `is_ascii`!)
  - `byte_to_line_col(&self, byte_offset: u32) -> ScodeResult<LineCol>`
  - `line_col_to_byte(&self, pos: LineCol) -> ScodeResult<u32>`
  - `utf16_to_line_col(&self, utf16_offset: u32) -> ScodeResult<LineCol>`
  - `line_col_to_utf16(&self, pos: LineCol) -> ScodeResult<u32>`
  - `byte_to_line_col_byte(&self, byte_offset: u32) -> ScodeResult<LineColByte>`
  - `line_col_byte_to_byte(&self, pos: LineColByte) -> ScodeResult<u32>`
  - `detect_eol(&self) -> EolKind`
- **Batch conversion APIs** (for 5k diagnostics / semantic tokens / search hits):
  - `batch_byte_to_line_col(&self, sorted_byte_offsets: &[u32], out: &mut Vec<LineCol>) -> ScodeResult<()>`
  - `batch_line_col_to_byte(&self, sorted_positions: &[LineCol], out: &mut Vec<u32>) -> ScodeResult<()>`
  - `batch_byte_to_utf16(&self, sorted_byte_offsets: &[u32], out: &mut Vec<u32>) -> ScodeResult<()>`
  - `batch_utf16_to_byte(&self, sorted_utf16_offsets: &[u32], out: &mut Vec<u32>) -> ScodeResult<()>`
  - Use a single forward chunk/line scan when inputs are sorted, falling back to per-item lookup if unsorted!

### 3. `diff.rs` — Multi-tier Diff Engine (`DiffScratch`, prefix/suffix fast path, `imara-diff`, block-local diff)
- `DiffScratch` reusable workspace (keeps `imara_diff::Diff`, line token buffers, etc. alive across edits to eliminate per-keystroke allocations!).
- `DiffResult { pub byte_edits: ByteEditList, pub utf16_edits: EditList, pub used_imara: bool, pub used_block_mode: bool }`.
- **Correctness invariant**: Applying `byte_edits` (or `utf16_edits`) sequentially to `old` MUST produce `new` **byte-for-byte identically** for EVERY possible UTF-8 string pair `(old, new)`, including empty strings, multi-byte UTF-8, 4-byte emoji surrogate pairs, CRLF/LF, single-line megabyte JSON, etc.!
- **Three-tier diff strategy**:
  - **Tier 0 (Equal check)**: Fast chunk-by-chunk comparison -> empty edit list if identical.
  - **Tier 1 (Common prefix + common suffix fast path on `(&Rope, &str)`)**:
    - Walk `old.chunks()` forward vs `new.as_bytes()` to find exact common prefix byte offset, aligned back to a UTF-8 char boundary.
    - Walk `old` backward from end vs `new.as_bytes()` to find exact common suffix byte offset (not overlapping prefix!), aligned forward to a UTF-8 char boundary.
    - If the remaining middle span is small (e.g. a localized single edit: `old_mid <= 4096 && new_mid <= 4096` OR one side is empty: pure insert / pure delete), emit ONE exact `ByteEdit` + `TextEdit` directly — NO `imara-diff` invocation at all!
  - **Tier 2 (Narrowed-window `imara-diff` Histogram + refinement for ≤ `diff_byte_cap` = 256 KiB)**:
    - Expand prefix/suffix to line boundaries around the narrowed changed region, run `imara-diff` (`Algorithm::Histogram`) ONLY on the changed lines, refine small hunks with byte-level prefix/suffix trimming, and produce clean minimal ascending edits (remember: carefully adjust offsets when emitting sequential vs simultaneous edits — document clearly AND guarantee `apply_byte_edits` / `apply_utf16_edits` matches `new` exactly!).
    - **Convention (MUST BE CRYSTAL CLEAR AND CONSISTENT)**: Edits in `DocDelta.edits` are in **pre-edit (base document) non-overlapping ascending order** (just like LSP `TextEdit` / `TextDocumentContentChangeEvent` when applied back-to-front, OR sequential — wait: pick **non-overlapping ascending base-document coordinates** because that is standard in LSP and allows O(1) validation AND unambiguous parallel/reverse application! Let's provide `apply_edits_to_string(base: &str, edits: &[TextEdit]) -> ScodeResult<String>` and `apply_byte_edits_to_rope(rope: &mut Rope, edits: &[ByteEdit]) -> ScodeResult<()>` applying in reverse order so base offsets stay exact!).
  - **Tier 3 (Large-file block-hash diff for > `diff_byte_cap`)**:
    - When `old` and `new` exceed `diff_byte_cap` (e.g., 1 MB, 10 MB, 50 MB) and the changed middle region after Tier 1 prefix/suffix trimming is still large (scattered edits across a huge file): partition into line-aligned blocks using `BlockHashIndex` / fast 64-bit block hashing, match identical blocks to narrow dirty block spans, and emit block-local edits (staying well within the ≤ 5 ms @ 10 MB and ≤ 15 ms @ 100 MB budgets in `docs/prd/040-editor-substrate.md` §8!).

### 4. `shadow.rs` — `ShadowDoc` implementing `DocSync.tla`
- Exact traceability to `specs/tla/DocSync.tla`:
  - State fields: `doc_id: DocId`, `rope: Rope`, `rev: Revision`, `saved_rev: Revision`, `server_rev: Revision`, `pending: bool`, `editor_len_utf16: u32`, `is_ascii: bool`, `exotic_breaks: usize`, `content_hash: u64`, `delta_history: VecDeque<DocDelta>`, `pending_local: VecDeque<PendingLocalEcho>`, `metrics: DocMetrics`, `scratch: DiffScratch`, `config: DocumentConfig`.
  - `DocMetrics`: `observe_calls: u64`, `echo_hits: u64`, `resync_count: u64`, `fast_path_diffs: u64`, `imara_diffs: u64`, `block_diffs: u64`, `apply_local_calls: u64`, `send_count: u64`.
  - `DocSnapshot`: cheap O(1) cloned `Rope` + `doc_id`, `rev`, `len_bytes`, `len_chars`, `len_utf16`, `len_lines`, `content_hash`, `is_ascii` + coordinate/slice query methods.
  - **Core DocSync actions**:
    - `ShadowDoc::new(doc_id: DocId, initial: &str) -> Self`
    - `ShadowDoc::with_config(doc_id: DocId, initial: &str, config: DocumentConfig) -> ScodeResult<Self>`
    - `observe_pending(&mut self, editor_len_utf16: u32)` — marks `pending = true`, updates `editor_len_utf16` (deferred observe on large files; enforces `DocSync` `Observe` action).
    - `observe(&mut self, value: &str) -> ScodeResult<Option<DocDelta>>` — Editor `onChange({ value })`:
      1. If `pending_local` has a matching queued programmatic edit (check `len_bytes`, `len_utf16`, `content_hash`, and exact chunk equality!), pop it, increment `echo_hits`, ensure `pending = false`, `editor_len_utf16 = mirror_len_utf16`, and return `Ok(None)` (no double delta!).
      2. If value equals current mirror (fast length + chunk equality): ensure `pending = false`, return `Ok(None)`.
      3. Otherwise compute minimal diff against `self.rope`, apply `byte_edits` **in-place** to `self.rope` (NO `Rope::from_str` rebuild unless >50% of document replaced!), update `is_ascii`, `exotic_breaks`, `content_hash`, `editor_len_utf16`, clear `pending`, bump `rev = rev.next()`, push to `delta_history`, return `Ok(Some(delta))`.
    - `apply_local(&mut self, edits: &[TextEdit]) -> ScodeResult<DocDelta>` — programmatic edit batch (LSP `edit()`, formatter): validates non-overlapping ascending edits against `len_utf16()`, converts to byte edits, applies in-place to `self.rope`, bumps `rev`, updates `editor_len_utf16` & `content_hash`, records expected post-edit hash/len in `pending_local` so the ensuing Editor `onChange` echo reconciles without double-counting, returns `DocDelta`.
    - `drain(&mut self, value: &str) -> ScodeResult<Option<DocDelta>>` — explicit `Drain` action when `pending == true`; brings mirror into exact agreement with `value`, clears `pending`, advances `rev` if changed.
    - `resync(&mut self, value: &str, origin: ChangeOrigin) -> DocDelta` — `Resync` action: replaces mirror with `value`, bumps `rev`, clears `pending` and `pending_local`, increments `resync_count` when `origin == ChangeOrigin::Resync`, returns full-replace `DocDelta`.
    - `prepare_send(&mut self) -> Option<Revision>` & `mark_sent(&mut self, rev: Revision) -> ScodeResult<()>` — enforces `DocSync.tla` `Send` & `SendWasSynced`: returns `None` if `pending` or `mirror_len_utf16 != editor_len_utf16` or `rev <= server_rev`; advances `server_rev` only monotonically up to `rev`!
    - `snapshot(&self) -> DocSnapshot`
    - `delta_since(&self, from: Revision) -> Option<Vec<DocDelta>>`
    - `mark_saved(&mut self, rev: Revision)` / `is_dirty(&self) -> bool`
    - `assert_invariants(&self)` (debug/test helper verifying EVERY `DocSync.tla` invariant: `server_rev <= rev`, `!pending => mirror_len_utf16 == editor_len_utf16`, `content_hash == hash_rope(&rope)`, `is_ascii` accurate!).

## Tests & Benchmarks
1. Unit tests + `proptest` suites in `crates/scode-doc/tests/docsync_props.rs`:
   - `observe_props`: matches `DocSync.tla` `Observe`/`Drain` invariants across arbitrary ASCII, CJK, emoji surrogate pairs, CRLF, exotic Unicode line breaks.
   - `delta_props`: `apply_local` + echo reconciliation, mismatch resync, out-of-order rejection, `prepare_send` / `SendWasSynced`.
   - `randomized_100_edit_reference_model`: 100+ randomized edits (insert/delete/replace/multi-edit/apply_local/resync) comparing `ShadowDoc` byte-for-byte and UTF-16-for-UTF-16 against a naive `String` reference model after every single step!
   - `coord_roundtrip_props`: every byte/char/UTF-16/`LineCol` conversion round-trips and matches naive reference on ASCII, CJK, 4-byte emoji, CRLF, and exotic breaks (`\u{0B}`, `\u{0C}`, `\u{85}`, `\u{2028}`, `\u{2029}`).
   - `batch_coord_equivalence`: sorted & unsorted batch conversions match single conversions 100%.
   - Large-file tests (1 MB and 10 MB diff correctness).
2. Divan benchmarks in `crates/scode-doc/benches/doc_bench.rs`:
   - `observe_single_char` at 1 KB, 64 KB, 256 KB, 1 MB
   - `observe_scattered_edits` at 64 KB, 256 KB
   - `observe_echo_reconcile` at 64 KB, 256 KB
   - `diff_block_mode` at 1 MB, 10 MB
   - `coords_utf16_ascii` vs `coords_utf16_unicode`
   - `batch_5k_diagnostics_coords`
   - `snapshot_clone`

## Verification (must ALL pass before reporting)
```sh
cargo fmt -p scode-doc
cargo test -p scode-doc
cargo clippy -p scode-doc --all-targets -- -D warnings
cargo bench -p scode-doc --no-run
cargo tree -p scode-doc | grep -E 'nsh|tree-sitter|tokio|serde_json' || true
```

Write a concise report (≤ 60 lines) to `research/notes/W1-doc.md` with files created, test counts, invariant coverage, and any open optimization opportunities you spotted.
Do NOT start subagents. Do NOT commit or push.
