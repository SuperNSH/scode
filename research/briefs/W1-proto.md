# Brief W1-proto — Implement `crates/scode-proto`

Repository: `/home/thragg/nsh/scode` (branch `feat/root-core`).
Scope: **ONLY `crates/scode-proto/`**. Do NOT touch `Cargo.toml` (root), other crates, `docs/`, `references/`, or git state.

## Required reading
- `AGENTS.md`
- `docs/project-structure.md` (§2–§3)
- `docs/prd/030-architecture.md` (§4, §7, §8)
- `docs/prd/100-performance.md` (§4, §7)

## Contract (exact public API for `scode-doc` and `scode-bench` to depend on)

Keep `#![forbid(unsafe_code)]` and `#![deny(missing_docs)]` in `crates/scode-proto/src/lib.rs`.
Re-export all public types at crate root (`pub use ...`).
NO `serde_json::Value`, NO `tokio`, NO `nsh` in public API or non-dev dependencies!

### 1. `id.rs`
- `#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)] pub struct DocId(pub u32);` with `Display` (`doc:<n>`) and `const fn as_u32(self) -> u32`.
- `#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)] pub struct Revision(pub u64);` with `pub const ZERO: Self = Self(0);`, `const fn next(self) -> Self`, `const fn as_u64(self) -> u64`, `const fn is_newer_than(self, other: Self) -> bool`, `Display` (`r<n>`).
- `#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)] pub struct RequestId(pub u64);` with `const fn next(self) -> Self`, `const fn as_u64(self) -> u64`, `Display`.

### 2. `position.rs`
- `#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)] pub struct ByteOffset(pub u32);`
- `#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)] pub struct Utf16Offset(pub u32);`
- `#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)] pub struct ByteRange { pub start: u32, pub end: u32 }` with:
  - `new(start: u32, end: u32) -> ScodeResult<Self>` (rejects `start > end` with `E_PARSE`)
  - `const fn new_unchecked_ordered(start: u32, end: u32) -> Self` (debug_assert start <= end, or clamp via `from_unordered(a, b)`)
  - `const fn len(self) -> u32`, `const fn is_empty(self) -> bool`, `const fn contains(self, offset: u32) -> bool`, `const fn overlaps(self, other: Self) -> bool`
  - `validate(self, doc_len_bytes: u32) -> ScodeResult<Self>` (never panics!)
- `#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)] pub struct Utf16Range { pub start: u32, pub end: u32 }` with the same validated methods against `doc_len_utf16: u32`.
- `#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)] pub struct LineCol { pub line: u32, pub column_utf16: u32 }` (0-based line, 0-based UTF-16 column).
- `#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)] pub struct LineColRange { pub start: LineCol, pub end: LineCol }` with `new`, `is_empty`, `contains`, `overlaps`.
- `#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)] pub struct LineColByte { pub line: u32, pub column_byte: u32 }`.
- `#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)] pub enum EolKind { #[default] Lf, CrLf, Cr, Mixed }` with `as_str(self) -> &'static str`.

### 3. `edit.rs`
- `#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)] pub struct TextEdit { pub start_utf16: u32, pub end_utf16: u32, pub new_text: Arc<str> }`
  - Constructors: `insert(at_utf16: u32, text: impl Into<Arc<str>>) -> Self`, `delete(start_utf16: u32, end_utf16: u32) -> ScodeResult<Self>`, `replace(start_utf16: u32, end_utf16: u32, text: impl Into<Arc<str>>) -> ScodeResult<Self>`
  - Methods: `old_len_utf16(&self) -> u32`, `new_len_utf16(&self) -> u32`, `is_noop(&self) -> bool`, `validate(&self, doc_len_utf16: u32) -> ScodeResult<()>`, `range(&self) -> Utf16Range`.
- `#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)] pub struct ByteEdit { pub start_byte: u32, pub end_byte: u32, pub new_text: Arc<str> }` with matching constructors and `validate(&self, doc_len_bytes: u32) -> ScodeResult<()>`.
- `#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)] pub enum ChangeOrigin { #[default] UserTyping, Programmatic, ExternalReload, Resync }`
- `pub type EditList = SmallVec<[TextEdit; 2]>;` and `pub type ByteEditList = SmallVec<[ByteEdit; 2]>;`
- `#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)] pub struct DocDelta { pub doc: DocId, pub from: Revision, pub to: Revision, pub origin: ChangeOrigin, pub edits: EditList, pub full_len_utf16: u32 }`
  - Helper methods: `is_empty(&self) -> bool`, `edits_slice(&self) -> &[TextEdit]`, `validate_monotonic(&self) -> ScodeResult<()>`, `coalesce_edits(edits: &mut EditList)` (merges adjacent/contiguous edits if valid and checks non-overlapping ascending order!).

### 4. `error.rs`
- `ErrorCode` enum with ALL 11 stable codes from `docs/prd/030-architecture.md` §7:
  `Io ("E_IO")`, `NotFound ("E_NOT_FOUND")`, `Conflict ("E_CONFLICT")`, `Encoding ("E_ENCODING")`, `Lsp ("E_LSP")`, `LspTimeout ("E_LSP_TIMEOUT")`, `Parse ("E_PARSE")`, `Cancelled ("E_CANCELLED")`, `Permission ("E_PERMISSION")`, `Unsupported ("E_UNSUPPORTED")`, `Internal ("E_INTERNAL")`.
  Implement `as_str(self) -> &'static str` and `Display`.
- `ScodeError` struct deriving `Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error`:
  - `pub code: ErrorCode`
  - `pub message: String`
  - `pub detail: Option<String>`
  - `pub retryable: bool`
  - `pub source_id: Option<String>` (use `#[serde(rename = "source")]` so JSON matches 030 §7 without colliding with `std::error::Error::source`!)
  - Ergonomic constructors & builder methods: `new`, `with_detail`, `with_retryable`, `with_source`, `invalid_range`, `out_of_bounds`, `conflict`, `cancelled`, `internal`.
- `pub type ScodeResult<T> = Result<T, ScodeError>;`

### 5. `config.rs`
- `DocumentConfig` (`diff_byte_cap: usize` = 256*1024, `large_file_bytes: usize` = 20*1024*1024, `readonly_file_bytes: usize` = 100*1024*1024, `block_size_bytes: usize` = 16*1024, `delta_history_cap: usize` = 64, `validate(&self) -> ScodeResult<()>`).
- `EditorConfig` (`tab_size: u8` = 4, `insert_spaces: bool` = true, `soft_wrap: bool` = false, `default_eol: EolKind` = Lf, `validate(&self) -> ScodeResult<()>`).
- `WorkspaceConfig` (`document: DocumentConfig`, `editor: EditorConfig`, `schema_version: u32` = 1, `validate(&self) -> ScodeResult<()>`, `merge_override(&mut self, patch: &WorkspaceConfigPatch)` with optional fields for layered settings per 030 §8).

## Tests & Benchmarks
- Comprehensive unit tests + `proptest` property tests in `crates/scode-proto/src/` and `crates/scode-proto/tests/proto_props.rs`:
  - Range validation (never panics on u32::MAX, inverted ranges, out-of-bounds)
  - `ErrorCode::as_str` exact match against all 11 codes in 030 §7
  - Serde JSON round-trips (using dev-dep `serde_json`)
  - `Revision` monotonicity, `TextEdit` UTF-16 length accuracy on ASCII/CJK/emoji surrogate pairs
  - Config default + validation + layered merge
- Divan benchmarks in `crates/scode-proto/benches/proto_bench.rs`:
  - Range validation, `TextEdit::new_len_utf16`, `DocDelta` construction (single-edit inline SmallVec vs multi-edit), config merge, JSON round-trip.

## Verification (must ALL pass before reporting)
```sh
cargo fmt -p scode-proto
cargo test -p scode-proto
cargo clippy -p scode-proto --all-targets -- -D warnings
cargo bench -p scode-proto --no-run
cargo tree -p scode-proto | grep -E 'nsh|tree-sitter|tokio|serde_json' || true
```
Note: in `cargo tree -p scode-proto -e normal`, `serde_json` MUST NOT appear (it is dev-only).

Write a concise report (≤ 50 lines) to `research/notes/W1-proto.md` with files changed, test counts, clippy/tree checks, and bench run summary.
Do NOT start subagents. Do NOT commit or push.
