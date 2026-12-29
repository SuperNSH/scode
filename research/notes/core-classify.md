# W89 WS1 — `scode-app::classify()` universal resource router (id `classify`)

| | |
|---|---|
| Status | done — all gates green, bench PASS |
| Owner | WS1 subagent (pi `zai/glm-5.4` thinking low, terminal `classify`) |
| Last updated | 2026-12-22 |
| Depends on | `/home/thragg/cache/scode-brief-classify.md`, `docs/ARCHITECTURE-EXTENSIONS.md` §4 / §7.1 / §8 / §9 #65 #68, `docs/project-structure.md` §3, `research/notes/ext-survey/comonad.md` row #12 |

Branch `core/classify` in `/home/thragg/nsh/scode-wt-classify`, cut from `master` `84ea18e`. Six
commits: `127c5c4` red proof → `234dd41` `classify.rs` → `9cbcbf1` open-path wiring → `a907080`
rustfmt → `78c0c5e` bench rows → `3fd10c8` notices. No file under `docs/`, `specs/`,
`references/`, `nsh.json`, `src/`, `App.tsx`, `ext/` was touched (`git diff --stat 84ea18e..HEAD`:
11 files, +1186/−3).

## What landed (exact paths)

| Path | Change |
|---|---|
| `Cargo.toml` | `[workspace.dependencies]`: `rustix = { version = "1", default-features = false, features = ["std", "fs"] }` and `imagesize = "=0.15.0"`, each with a one-line `why:`; `Cargo.lock` gains `imagesize 0.15.0` (rustix 1.1.6 was already transitive) |
| `crates/scode-app/Cargo.toml` | `rustix.workspace = true`, `imagesize.workspace = true` |
| `crates/scode-app/src/classify.rs` (new, `pub mod`) | `CLASSIFY_MAX_READ = 64 KiB`, `MAX_STANDARD_RASTER_PIXELS = 24 MP`, `MAX_STANDARD_RASTER_BYTES = 64 MiB`; DTOs `ResourceKind` (`TextSource{is_svg}`, `StandardRaster{width,height,bytes,format}`, `OversizedOrExoticImage{width?,height?,bytes,format,reason}`, `Pdf{bytes}`, `Archive{bytes,format}`, `UnknownBinary{bytes,magic:[u8;8]}`), `ImageFormat` (Png, Jpeg, WebP, Gif, Ico, Bmp, Tiff, Psd, Exr, Heic, Avif, Raw, Other(String)), `ArchiveFormat` (`Zip`; enum is open for more), `OversizeReason` (Pixels, Bytes, Exotic), `ClassifiedResource{path,bytes,kind,head_bytes_read}`; `ResourceKind::tag()` (= serde externally-tagged variant name, unit-tested against `serde_json`), `describe()`; `classify_path` (rustix `open(RDONLY\|NOFOLLOW\|CLOEXEC)`, `fstat` regular-file gate, one ≤ 64 KiB read loop with `EINTR` retry), `classify_bytes` (pure), `classify_open(path, open)` seam, `App::classify(project, path)` (`resolve_inside` + `classify_path`), `refusal()` building the `classified:<tag>` detail. `#![forbid(unsafe_code)]` and `#![deny(missing_docs)]` unchanged at crate root; no `std::fs::File::open` anywhere in the module |
| `crates/scode-app/src/lib.rs` | `pub mod classify;` + re-exports of the DTOs and the three functions |
| `crates/scode-app/src/project.rs` | `project_root` made `pub(crate)`; `open_document_locked_inner` calls `classify_path(&resolved)` after the already-open short-circuit and **before** any `state.fs.read(..)`; non-`TextSource` → `E_UNSUPPORTED` whose `detail` starts with `classified:<tag>: …`; the existing read/decode path is unchanged (the full-content `is_binary_bytes` gate still runs after the read) |
| `crates/scode-app/tests/w90_classify.rs` (new) | 7 tests, see below |
| `crates/scode-bench/src/scenarios.rs` | scenarios `classify_sparse_400mb` and `classify_text_64k` (fixture via `File::set_len(400 MiB)` / 64 KiB ASCII lines under `TMPDIR`, removed after the run); `ALL_SCENARIOS` +2, tiny-count test 26 → 28 |
| `crates/scode-bench/src/audit.rs` | p95 budget `classify_sparse_400mb/classify_ms ≤ 0.2 ms` (ARCH-EXT §7.1 "Classify (< 0.2 ms)") + note + audit unit row; `classify_text_64k` reported as `NO-BUDGET` |
| `crates/scode-bench/src/main.rs` | usage lines, `--self-test` record count 28 |
| `THIRD_PARTY_NOTICES.md` | one row: comonad image header guard, `ext/comonad-native/src/images.rs`, MIT (license file read at `/home/thragg/nsh/scode/references/comonad/LICENSE`: "MIT License, Copyright (c) 2026 Yinghai Zhao"), marked **idea** (no code copied) |

Classification order in `classify_bytes` (magic first, extension never consulted): `%PDF-` in the
first 1 KiB → `PK\x03\x04`/`PK\x05\x06`/`PK\x07\x08` → image header via `imagesize::image_type` +
`blob_size` (PNG/JPEG/WebP/GIF/ICO/BMP are standard when `w·h ≤ 24 MP && bytes ≤ 64 MiB`, else
`Pixels`/`Bytes`; every other format `imagesize` names → `Exotic`; dimensions `None` when the
header did not fit in the head → `Bytes` if over 64 MiB else `Exotic`) → SVG (`<svg` after optional
XML declaration / doctype / comments / whitespace, case-insensitive) → text → `UnknownBinary`.

## Deviations from the brief (both forced by existing tests that must stay green)

| # | Brief rule | Implemented | Why (file:line) |
|---|---|---|---|
| D1 | text = no NUL **and** valid UTF-8 (after trimming ≤ 3 trailing bytes) | text = `!is_binary_bytes(head)` (the editor's own gate: UTF-8/UTF-16 BOM → text, else no NUL in the 8 192-byte sniff window); UTF-8 validity only decides `is_svg` | `crates/scode-app/tests/w32_gaps.rs:440-450,571-577` open Latin-1 files (`caf\xe9`) as text via chardetng/Latin-1; a UTF-8 requirement would refuse them |
| D2 | NUL anywhere in the 64 KiB head → binary | NUL inside the first 8 192 bytes → binary (same `is_binary_bytes`); a NUL at byte 8 192 or later stays text, exactly as before | `crates/scode-app/tests/w32_gaps.rs:663-681` asserts the file with the NUL at 8 192 **opens** non-binary ("8192 boundary opens") |

Consequence of D2 (residual, owner decision): a binary whose first 8 KiB are NUL-free (e.g. a text
prefixed payload) is still `TextSource` and still takes the old ≤ 512 MiB read before the existing
full-content gate refuses it. Raising the sniff window is a one-line change in
`crates/scode-app/src/gaps.rs` (`BINARY_SNIFF_BYTES`) but flips the w32_g8 boundary test, so it was
not done here. Measured impact: none for the 400 MiB sparse case (zero head → `UnknownBinary`).

Two smaller judgement calls: (a) `imagesize` hits whose header is clean text are treated as text
unless the format has a non-ASCII magic (`Png, Jpeg, WebP, Gif, Ico, Tiff, Psd, Exr, Heic`): a prose
file starting with `BM`, `P1` or `farbfeld` must not become a BMP/PNM/farbfeld image (the brief's
"extension never decides alone" applied to ASCII-lookalike magics). (b) `allow_binary: true` (the
user's explicit "Open as Text") keeps master's behaviour for every kind instead of refusing; the
brief's "only `TextSource` proceeds" holds for every default open.

## Tests (`crates/scode-app/tests/w90_classify.rs`)

1. `w90_classify_sparse_400mib_reads_at_most_64k` — 400 MiB sparse file (`set_len` under
   `TMPDIR`): `App::classify` → `UnknownBinary{bytes: 400 MiB, magic: [0x7f,E,L,F,0,0,0,0]}`,
   `head_bytes_read ≤ 64 KiB`; `rchar` from `/proc/self/io` before/after one `classify_path` call
   differs by ≤ 64 KiB + 4 KiB; `classify_open` seam with a counting reader returns the same value.
2. `w90_open_document_never_reads_more_than_64k_of_a_400mib_binary` — injected `FileSystem` via
   `AppConfig::with_fs` records `max` for the target path and panics if `max > 64 KiB`;
   `open_document` → `E_UNSUPPORTED`, detail starts with `classified:UnknownBinary`, no handle.
3. `w90_classify_bytes_table` — 25 generated-in-test cases: PNG 1×1; PNG IHDR 6000×5000 (→
   `Pixels`); JPEG SOF0 640×480; GIF87a; WebP VP8 / VP8L / VP8X; BMP; ICO; TIFF `II*`; 1×1 PNG
   with 70 MiB total (→ `Bytes`); `%PDF-1.4` at 0 and at 900 (→ `Pdf`) and at 2000 (→ text);
   `PK\x03\x04`, `PK\x05\x06`, `PK\x07\x08`; UTF-8 prose; UTF-16LE BOM; UTF-8 BOM; SVG with
   `<?xml …?>` + `<!-- c -->`; ELF; NUL inside; empty file.
4. `w90_classify_bytes_text_boundaries_at_the_64k_cut_and_the_sniff_window` — 3-byte code point
   split at byte 65535/65536 (`é`, `€`, and a 0xE2 0x82 lead split) → text; trailing invalid byte
   without NUL → text (D1); NUL at 65535 → text, at 8191 → `UnknownBinary`, at 8192 → text (D2).
5. `w90_extension_never_decides` — `.txt` holding a PNG header → `StandardRaster{Png,4×4}`;
   `.png` holding text → `TextSource`.
6. `w90_classify_path_errors` — directory → `E_UNSUPPORTED` ("not a regular file"); symlink →
   `E_UNSUPPORTED` (`O_NOFOLLOW` → `ELOOP`); missing → `E_NOT_FOUND`; via `App::classify`:
   outside the project → `E_PERMISSION`, directory → `E_UNSUPPORTED`, file → `TextSource`.
7. `w90_open_document_refusal_tokens_and_allow_binary_override` — `.png`/`.pdf`/`.zip` opens →
   `E_UNSUPPORTED` with details `classified:StandardRaster:` / `classified:Pdf:` /
   `classified:Archive:`; `.svg` opens as text; `allow_binary: true` still opens the PNG as text.

Unit tests inside `classify.rs`: `tag_matches_serde_variant_name`, `svg_prefix_skipping`.

## Red / green proof

Red (master's `project.rs`, before any wiring; separate target dir `~/cache/classify-red-target`,
`cargo test -p scode-app --test w90_classify`, only test 2 existed at that commit):

```
running 1 test
test w90_open_document_never_reads_more_than_64k_of_a_400mib_binary ... FAILED
---- w90_open_document_never_reads_more_than_64k_of_a_400mib_binary stdout ----
thread 'w90_open_document_never_reads_more_than_64k_of_a_400mib_binary' (3659926) panicked at crates/scode-app/tests/w90_classify.rs:86:13:
open_document asked FileSystem::read for 536870912 bytes of the 400 MiB binary
test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out
```

Green (after `9cbcbf1`, same command, `CARGO_TARGET_DIR=~/cache/classify-target`):

```
test w90_open_document_never_reads_more_than_64k_of_a_400mib_binary ... ok
test w90_open_document_refusal_tokens_and_allow_binary_override ... ok
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 5 filtered out
```

## Commands and counts (every shell: `PATH=~/.bun/bin:~/.cargo/bin:~/.local/bin`, `TMPDIR=$HOME/cache/tmp`,
`CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_TARGET_DIR=$HOME/cache/classify-target`, `CARGO_BUILD_JOBS=2`,
`bash ~/cache/scode-build-guard.sh` before each cargo invocation; no `/tmp`)

| Command | Result |
|---|---|
| `cargo test -p scode-app` | **377 passed / 0 failed / 5 ignored** (lib 160/0/1, app 62/0/0, real_server 0/0/1, w31_perf 9, w31b_x3 1, w32_gaps 14/0/1, w32_intel 23, w43 9, w44 13, w46 6, w51 10, w54 12, w57 9, w59 4, w60 2, w62 1, w64 2, w67_formatting 2, w67_parity 11, w67_structural 3, w68_settings 12/0/1, w69_listdir 5/0/1, w90_classify 7) |
| `cargo test -p scode-bench` | **60 passed / 0 failed / 0 ignored** |
| `cargo clippy -p scode-app -p scode-bench --all-targets -- -D warnings` | clean |
| `cargo fmt --all -- --check` | clean |
| `cargo check --workspace` | ok (root workspace still resolves with the two new pins) |
| `cargo run --release -p scode-bench -- --scenario classify_sparse_400mb --scenario classify_text_64k --audit --json ~/cache/classify-bench.json` | see below |

Two earlier red runs of the full suite are worth recording: the first `classify.rs` sliced
`rest[..4]` on a `&str` and panicked on a document starting with a multi-byte char
(`find_replace_regex_literal_case_whole_word_and_groups`, `cursor_capabilities_round_trip_mock`);
fixed by comparing bytes. The second refused the Latin-1 and NUL-at-8192 fixtures (D1/D2 above).

## Measured numbers

Bench output (release profile, `opt-level=3`, `lto=thin`, load avg 2.41, 30 samples, nearest-rank
percentiles as implemented by `scode-bench`; method string in each record):

```
classify_sparse_400mb classify_ms fixture=sparse-400mb-set_len p50=0.0082 p95=0.0091 p99=0.0105 ms allocs/op=2.00 bytes/op=65619.0 outliers=0 n=30
classify_text_64k   classify_ms fixture=text-64k-ascii-lines p50=0.0104 p95=0.0414 p99=0.1850 ms allocs/op=2.00 bytes/op=65611.0 outliers=2 n=30
```

| Row | Budget | Measured | Verdict |
|---|---|---|---|
| `classify_sparse_400mb` | p95 ≤ 0.2 ms (§7.1) | **p50 0.0082 ms, p95 0.0091 ms, p99 0.0105 ms**, 2 allocs / 65 619 B per op (the 64 KiB head + the `ClassifiedResource` path) | **PASS** (22× under budget) |
| `classify_text_64k` | none (reported) | p50 0.0104 ms, p95 0.0414 ms, p99 0.1850 ms (2 outliers = page cache / scheduler jitter on a fresh 64 KiB file) | NO-BUDGET |

Budget kept at 0.2 ms as specified (no miss, so no ×1.5 re-basing). Read bound: `rchar` delta
around one `classify_path` on the sparse file ≤ 68 KiB asserted in test 1 (the observed first
attempt was 131 184 B for **two** calls + two `/proc/self/io` reads, i.e. 65 592 B per call =
64 KiB + 96 B of `/proc/self/io` text — the test now measures one call). Structural §8 checks
(PSS slope, wakeups, idle processes) are not applicable to a header read and were **not** measured
(assumed: no thread, no process, no allocation beyond the head buffer — by code reading). The
`Avif` / `Raw` variants are reserved and never produced by `imagesize` 0.15.0 (HEIF containers
surface as `Heic`); **assumed**, not verified against an AVIF fixture.

## Residuals

- D1/D2 above: text/binary boundary = the existing 8 192-byte NUL sniff, not "64 KiB NUL-free +
  valid UTF-8". Owner decision if the brief's rule is wanted; it breaks w32_gaps g4/g8 as written.
- `OversizeReason` has no variant for "standard format, dimensions not in the first 64 KiB"
  (e.g. JPEG with > 64 KiB EXIF before SOF): reported as `Bytes` over 64 MiB, else `Exotic`, so the
  UI routes it through the guarded `scode-img` path. Suggest an `UnknownDimensions` variant later.
- ASCII PNM (`P1/P2/P3`) and ASCII-HDR images classify as text (clean-text overrule) and open in
  the editor rather than the image banner.
- `imagesize` is pulled with its default features (all formats); a feature-trim (`png, jpeg, webp,
  gif, ico, bmp, tiff, psd, exr, heif`) would drop ~15 unused format parsers at the cost of the
  `Other(String)` catch-all; not done to keep the pin's behaviour independent of feature flags.
- The red-proof target dir `~/cache/classify-red-target` (1.6 GiB) was deleted after the run; the
  green target dir `~/cache/classify-target` is left for the orchestrator's verification.
