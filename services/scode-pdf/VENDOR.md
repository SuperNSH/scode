# VENDOR.md — provenance of the vendored code in `services/scode-pdf`

| | |
|---|---|
| Source | `references/darkline` @ `c4c4f8e` (release 1.5.1, "release: bump version to 1.5.1 and add release notes (#638)"), read at `/home/thragg/nsh/scode/references/darkline/` (shallow clone, read-only) |
| License | **MIT OR Apache-2.0** — `LICENSE-MIT` ("Copyright (c) 2026 Anomaly") and `LICENSE-APACHE` copied verbatim to `services/scode-pdf/LICENSE-MIT` / `LICENSE-APACHE`. Upstream has no per-file license headers; the root licence files are the notice. |
| Vendored | 2026-12-23, workstream WS3 (`docs/ARCHITECTURE-EXTENSIONS.md` §2 row C3, §3, W93), branch `core/pdf` |
| Rule | copied as-is, then the minimum edits below, each recorded here. `#![forbid(unsafe_code)]` applies to `services/scode-pdf/src` only: the vendored crates carry upstream's own `unsafe` (`memmap2` in `document.rs`, the counting allocator in `memtag.rs`), unchanged. |

## What is here

| Path | From | What |
|---|---|---|
| `reader-core/` | `crates/core` | the PDF engine behind a UI-free `Document` API (hayro + vello_cpu), 32 k LOC |
| `reader-export/` | `crates/export` | PDF → Markdown / plain text (geometry only, no models) |
| `vendor/hayro-{syntax,interpret,font,cmap,jbig2,jpeg2000}/`, `vendor/zune-jpeg/`, `vendor/vello_cpu/`, `vendor/vello_common/`, `vendor/vello_shaders/` | `vendor/<crate>/` | the crates.io releases with darkline's hardening patches **already applied** (the sources are the patched ones) |
| `vendor/*.patch` | `vendor/*.patch` | the original diff of each vendored crate against its crates.io release, kept beside the sources for provenance (regenerated upstream by `scripts/vendor-patch.sh`). The per-patch rationale is the comment block in darkline's root `Cargo.toml` (`[patch.crates-io]`, lines 72–165). |
| `tests/fixtures/fuzz/fuzz-*` (14 files, 132 KiB) | `fuzz/regressions/` | the regression seeds |
| `tests/fixtures/{cyclic_page_tree,huge_mediabox,recursive_xobject}.pdf` | `crates/core/tests/fixtures/` | hostile fixtures used by reader-core's `tests/it/limits.rs` |

Not vendored, by the brief: `vendor/vello` (GPU, for the Rune GPU renderer), `vendor/p12-keystore` and
`vendor/pkcs12` (signing), `crates/pdf3d`, `crates/ocr`, `ocr-wasm`, `ops`, `scan`, `sign`, `render-gpu`,
`ink-*`, `js`, `mcp`, `plugins*`, `rune-view`, `view-core`, `mobile-view`, `i18n`, `log`, `ffi`, and
`rust-toolchain.toml` (it pins 1.99.1; this workspace builds with the installed 1.100.1).

## Vendored crates: licenses (read from each `Cargo.toml` and `LICENSE-MIT`)

| Crate | Version (crates.io release the patch applies to) | License | Copyright notice |
|---|---|---|---|
| hayro-syntax | 0.9.0 | Apache-2.0 OR MIT | The Hayro Authors |
| hayro-interpret | 0.9.0 | Apache-2.0 OR MIT | The Hayro Authors |
| hayro-font | 0.5.0 | Apache-2.0 OR MIT | The Hayro Authors |
| hayro-cmap | 0.1.1 | Apache-2.0 OR MIT | The Hayro Authors |
| hayro-jbig2 | 0.4.0 | Apache-2.0 OR MIT | The Hayro Authors |
| hayro-jpeg2000 | 0.5.0 | Apache-2.0 OR MIT | The Hayro Authors |
| zune-jpeg | 0.5.15 | MIT OR Apache-2.0 OR Zlib | zune-image developers |
| vello_cpu | 0.3.0 | Apache-2.0 OR MIT | the Vello Authors |
| vello_common | 0.3.0 | Apache-2.0 OR MIT | the Vello Authors |
| vello_shaders | 0.11.0 | Apache-2.0 OR MIT | the Vello Authors |

Changes to the vendored crate directories at vendoring: **none** to any source file. Only their `Cargo.lock` files
were removed (10 files: a path dependency's lock file is ignored by Cargo and would only confuse
readers; the one lock that matters is `services/scode-pdf/Cargo.lock`). The audit v3 fix pass
(`research/notes/audit-v3-fix-pdf.md`, H12) later changed three files of `vendor/hayro-interpret`, recorded
under *`vendor/hayro-interpret`: every change* below; the `.patch` files beside the sources still
describe darkline's patches only.

`vello_shaders` is **not** in the `[patch.crates-io]` table: `vello_cpu` 0.3 does not depend on it
(only darkline's GPU renderer does), so a patch entry is "not used in the crate graph" and Cargo warns.
It is kept for provenance with its `.patch`, as the brief asks; it compiles nothing here.

## `vendor/hayro-interpret`: every change (audit v3, branch `fix/pdf`)

Upstream 0.9.0 with darkline's patch as vendored, plus three edits, each marked `/// Patched (ours)` in the
source (the marker darkline's own patches use). Reason for all three: the interpreter accumulated
unbounded state **before** any device call, so no first-party budget or cancel check ran
(`research/notes/audit-v3-fix-pdf.md`, H12: a 2 KiB Flate stream took 531 MiB, a 68 KiB one 736 MiB).

| File | Change |
|---|---|
| `src/interpret/text.rs` | `MAX_GLYPHS_PER_RUN = 16_384`: `append_text_string` now takes the device and shows the run (`show_glyph_run`) whenever the scratch holds that many glyphs, so a `Tj` with millions of characters never holds them all and the device hears of it every 16 k glyphs. `append_text_string(ctx, device, resources, text)` is `pub(crate)`; its one caller in `mod.rs` passes `device`. Drawing is unchanged: every glyph keeps its own transform and the text state advances per glyph as before. |
| `src/context.rs` | `MAX_PATH_ELEMENTS = 1_000_000` and `Context::path_room()`: the most segments one path accumulates before it is painted (48 bytes a segment). |
| `src/interpret/mod.rs` | `RectPath`, `MoveTo`, `LineTo`, `CubicTo`, `CubicStartTo`, `CubicEndTo` append to the path only while `path_room()`: millions of path operators without a painting one are dropped past the cap instead of growing unseen by any device budget (8 M `m` operators took 736 MiB). |

## `reader-core`: every change

The vendoring changes are below. The audit v3 fix pass (`research/notes/audit-v3-fix-pdf.md`) then
changed `src/{backend,document,memtag,ocr,render,text}.rs`, `src/hayro/{mod,text}.rs` and
`src/hayro/render/{mod,batch}.rs` (glyph and path caps, neighbour-bounded line joining, the scoped
cancel token, the allocator's hard cap, OCR planning switch, `PageContent::truncated`), and added
`tests/hard_cap.rs`.

`Cargo.toml`:

| Change | Why |
|---|---|
| features `ocr`, `store`, `system-fonts` removed; `threads` and `serde` kept | those code paths pull `reader-ocr`, `blake3`/`serde_json` and `fontique`, none of which the viewer may carry |
| dependency `reader-3d` (non-optional path dep on `crates/pdf3d`) removed | 3D annotations are out of scope (decision 59); the modules that used it are deleted below |
| dependencies `reader-ocr`, `blake3`, `serde_json`, `fontique` removed | only the removed features used them |
| dev-dependencies `jpeg-encoder`, `reader-ops` removed | `reader-ops` is an excluded crate; it was used by the deleted OCR-cache tests, and `jpeg-encoder` by a `tests/it/jpeg.rs` that does not exist at `c4c4f8e` |
| `[lib] test = false`, `doctest = false` kept | as upstream; `tests/it` runs under `cargo test -p reader-core` |

Source files **deleted** (each only compiled behind a removed feature, or for 3D):

| File | Why |
|---|---|
| `src/pdf3d.rs` (187 LOC), `src/hayro/pdf3d.rs` (691 LOC) | 3D annotation posters/scenes on `reader-3d` |
| `src/store.rs` (158 LOC) | on-disk store for the OCR cache (feature `store`) |
| `src/hayro/system_fonts.rs` (234 LOC) | system font lookup through `fontique` (feature `system-fonts`); hayro's embedded standard 14 fonts + cmaps are what scode-pdf draws with |

Source files **changed**:

| File | Change |
|---|---|
| `src/lib.rs` | `pub mod pdf3d;`, `pub use reader_3d;`, `#[cfg(feature = "store")] pub mod store;`, `#[cfg(feature = "ocr")] pub use ocr::{OcrCache, OcrEngine};` removed. `pub mod ocr;` stays: it holds the `Recognizer` trait hook and `ocr::plan`, which `document.rs` uses without the feature. |
| `src/hayro/mod.rs` | `mod pdf3d;`, `mod system_fonts;`, the `posterless` field and `posterless()` method, the 3D branches of `display_list`, the `pdf3d::forget_*` calls in `Drop`, and `Backend::{models_3d, decode_model_3d}` removed; `settings()` no longer wraps the font resolver (it is hayro's own now). |
| `src/hayro/raster.rs` | `pdf3d::trim_scenes/trim_posters` in `trim_caches` and the two `composite_posters` calls removed; the two `let mut data` that no longer need `mut`. |
| `src/backend.rs` | default `Backend::{models_3d, decode_model_3d, open_viewer_3d}` removed. |
| `src/document.rs` | `Document::{models_3d, decode_model_3d, open_viewer_3d}` removed; `file_hash`/`hashing` fields, `file_hash()`, `hash_file_in_background()` (the one thread per document — **open now spawns 0 threads**, proven by `tests/lifecycle.rs`), `recognize_cached` and the `#[cfg(feature = "ocr")]` cache branches removed; `recognize` keeps its behaviour without a cache. |
| `src/outline.rs` | `LinkTarget::View3D` removed (nothing produces it any more). |
| `src/hayro/outline.rs` | `go_to_3d_view`, `go_to_3d_view_action` and their two call sites removed; a `GoTo3DView` action now falls through to the next `/Next` target like any other action the core does not execute. |
| `src/ocr.rs` | `mod cache` (`OcrCache`, `OcrCacheRef`, on `crate::store`) and `mod engine` (`OcrEngine`, on `reader-ocr`) removed; `OcrWord/OcrLine/OcrRegion/OcrPage`, `Recognizer`, `plan` and `TextPage`'s OCR merge stay (plain data types and the trait a host implements). |
| `src/fonts.rs` | the three `#[cfg(feature = "system-fonts")]` arms removed; `covering`, `family`, `canonical_family` now always return `None` (their documented "no system fonts" behaviour). |
| `src/memtag.rs` | **added** `pub fn live_bytes() -> isize` and `pub fn peak_bytes() -> isize` (two reads of existing statics): the service's 512 MiB cap polls them without parsing `report()`'s string. Nothing else changed. |

Tests (`tests/it`):

| File | Change |
|---|---|
| `main.rs` | `mod ocr_cache; mod ocr_merge;` removed |
| `ocr_cache.rs`, `ocr_merge.rs` | deleted (`#![cfg(feature = "ocr")]`, `reader-ops`) |
| `limits.rs` | two paths: `../../fuzz/regressions` → `../tests/fixtures/fuzz`, `../../../../vendor/…/CGATS001Compat-v2-micro.icc` → `../../../vendor/…` (the fixtures and the vendor tree live one level up here) |
| `syntax_brotli_and_encrypted_xref.rs` | the four tests that encrypt with `reader-ops` (`encrypted_pdf_with_damaged_xref_…` ×3, `attachment_only_pdf_with_damaged_xref_opens_without_password`) and their helpers removed; `corrupt_startxref` kept for `unencrypted_pdf_with_damaged_xref_still_opens_cleanly`; `ErrorKind` import dropped |
| `cjk_and_jpx.rs` | `ink_box` and `a_substitute_draws_vertical_forms_in_a_vertical_cmap` (both `#[cfg(feature = "system-fonts")]`) removed |
| `substitute_fonts.rs` | `a_non_embedded_font_the_system_has_is_drawn_with_it` (`system-fonts`) removed |
| `fonts_text.rs` | `a_character_the_standard_font_lacks_is_drawn_with_the_systems_or_not_at_all` keeps only its no-system-fonts assertion |

Result: `cargo test -p reader-core` → **99 passed / 0 failed** (`tests/it/main.rs`), see `research/notes/core-pdf.md`.

Kept on purpose: `memtag.rs` (the counting allocator), the `Backend`/`Rasterizer` split,
`Document::{open_file, from_bytes, render, text_page, find, page_sizes_quick, outline, is_encrypted, info}`,
`RenderRequest`/`Bitmap` (straight RGBA8; the service never calls `render_into`), `CancelToken`,
`FindRequest`, the display-list / glyph / text-index budgets and every decode cap of the hayro patches,
`PageRenderer` (`tiles.rs`, the tile-cache type) compiles because `tests/it/tiles.rs` uses it —
**scode-pdf never constructs it: zero bitmap/tile cache in the service**.

## `reader-export`: every change

| File | Change |
|---|---|
| `Cargo.toml` | features `files`, `serde`, `json`, `docx`, `xlsx`, `edit`, `images` removed (`threads` kept); dependencies `reader-ops`, `png`, `jpeg-encoder`, `image-webp`, `serde`, `schemars`, `serde_json`, `zip`, `rust_xlsxwriter` removed; `reader-core` path is `../reader-core`; dev-dependency `zip` removed with its test; description trimmed to "PDF to plain text and Markdown" |
| `src/lib.rs` | `mod docx; pub mod files; pub mod images; pub mod replace; mod xlsx;` and `#[cfg(feature = "json")] mod json;` removed with their `pub use`s; `Format::{Docx, Xlsx}` and the `Sheets` enum (Excel only) removed, `Options.sheets` with them; the docx/xlsx arms of `export` and the `flow_report` helper (binary formats only) removed; the `serde`/`schemars` `cfg_attr`s on `TableInfo`, `BlockCounts`, `Report` removed; module doc lists Markdown and plain text only; `ImageWriter`'s doc no longer names `files::ImageFiles` |
| `src/docx.rs`, `src/xlsx.rs`, `src/images.rs`, `src/files.rs`, `src/replace.rs`, `src/json.rs` | deleted (one per removed feature; each only compiled behind it) |
| `src/model.rs` | `TableMethod`'s `serde` `cfg_attr` removed |
| `src/page.rs` | `LinkTarget::View3D` dropped from one match arm |
| `tests/` | deleted (the xlsx round-trip test; needed `zip`) |

Upstream's reader-core is otherwise byte-identical (`diff -rq` against `references/darkline/crates/core` lists exactly the files above).
