# Audit v3 follow-up — `services/scode-img` M24, M25 and the six img LOWs (`fix/img-rem`)

| | |
|---|---|
| Status | **done** — M24, M25 and five of the six LOWs fixed red-first; the sixth (truncated deflate) does not reproduce on the pre-fix code (proof below, no code changed for it). Workspace gate: fmt clean (`-p scode-img`, verbatim `vendor/memtag.rs` untouched), clippy `-D warnings` clean, `cargo test --workspace` **57 passed / 0 failed / 1 ignored** (was 35 / 0 / 1) |
| Owner | subagent fix-img-rem (pi `zai/glm-5.4` thinking medium, terminal `t1jg`), build slot 1 |
| Last updated | 2026-12-24 |
| Depends on | `/home/thragg/cache/audit-opus.md` (M24, M25, Image/archive LOWs), `/home/thragg/cache/audit-fix-followup-prompt.md` (F1), `research/notes/ROOT-CORE-SUMMARY.md` §16.3, `research/notes/audit-v3-fix-img-archive.md` (what the previous agent left open), `research/notes/core-img.md` (the service's contract) |

Branch `fix/img-rem` @ `/home/thragg/nsh/scode-wt-fix-img-rem`, cut from `master` `2dca108`. Owned and touched:
`services/scode-img/{src,tests,benches}/**` and this note; nothing under `docs/`, `specs/`, `references/`, no UI file.
`#![forbid(unsafe_code)]` and `#![deny(missing_docs)]` intact; no new dependency (the `Cargo.lock` is unchanged; the
Adam7 test fixtures are written by hand with stored deflate blocks because the `png` 0.18 encoder cannot interlace).

Verified = run on this box (Linux 6.12, 6 vCPU, 11 GiB, no swap). Every cargo command ran through
`~/cache/tmp/img-rem-cargo.sh` (`CARGO_TARGET_DIR=$HOME/cache/fix-img-rem-target`, `CARGO_BUILD_JOBS=2`,
`CARGO_PROFILE_DEV_DEBUG=0`, `TMPDIR=$HOME/cache/tmp`, `flock -o $HOME/cache/tmp/cargo-slot-1.lock`, `free -g` ≥ 3 GiB
available checked first). Red runs on the untouched tree: `~/cache/tmp/img-rem-red-lib-final.log` (lib unit tests,
16 passed / **9 failed**), `~/cache/tmp/img-rem-red-svc-final.log` (`tests/audit_v3.rs`, 3 passed / **7 failed**).
Green: `~/cache/tmp/img-rem-green-full.log` (57 / 0 / 1), `~/cache/tmp/img-rem-clippy.log`.

## Items

| id | file:line after | fix | test | red → green |
|---|---|---|---|---|
| **M24** header | `src/header.rs:106` (`PngHeader`), `:138-157` (`bytes_per_pixel`, `decoded_bytes`, `fits_cap`), `:233` (`png_header` reads IHDR depth/colour/interlace) | `Info::decoded_bytes()` is `w*h*8` for a 16-bit PNG (any colour type, interlaced or not), `w*h*4` otherwise; `Info::fits_cap(cap)` compares that against the cap; `open.decodedBytes` follows | `header::tests::m24_16_bit_header_counts_eight_bytes` (lib); `tests/audit_v3.rs:109` `m24_a_16_bit_png_counts_eight_bytes_per_pixel` (120×60 16-bit PNG through the supervisor) | red: `decodedBytes 28800` / `Some(28800)` (4 bytes/pixel) → green: `57600` / `Some(57600)` |
| **M24** decode | `src/decode.rs:45` (`needs_streaming`), `:52-57` (`full` refuses what the header accounts over the cap), `:82` (the `image` decoder's `total_bytes()` must fit the cap too), `:96-208` (`stream_png`: `factor ≥ 1`, row by row via `png::Reader::read_row`, whole frame via `next_frame` for Adam7 and `RgbaImage::from_raw` without a copy at factor 1); `src/main.rs:152,269` (`fits_cap` decides full vs reduced vs refused) | A 16-bit PNG never goes through `image`'s 16-bit RGBA buffer: `decode::full` decodes it with the `png` crate straight to 8-bit RGBA (`EXPAND \| STRIP_16 \| ALPHA`), one row at a time (or the whole Adam7 frame), so the live allocation stays within the 8 bytes/pixel the header accounts. The cap is a parameter of `decode::full(file, info, cap)` / `decode::stream_png(file, info, factor, cap)` / `memory::{check_cap, cap_error, png_limits}` / `Watchdog::with_cap` (the service passes `DECODE_CAP`), so the refusal is proven on a 120×60 image instead of a 64 Mpx one | `decode::tests::m24_a_16_bit_full_decode_holds_no_more_than_its_accounted_bytes` (600×400, `memtag::watched_high` after `full`), `m24_b_…interlaced…`, `m24_c_a_16_bit_png_past_a_small_cap_is_refused_before_any_decode` (cap 57 599 B → `E_UNSUPPORTED "image exceeds 57599 bytes decode cap"`, cap 1 MiB → decodes; `stream_png(2)` works at the small cap); `tests/audit_v3.rs:126` `m24_b_a_16_bit_interlaced_png_counts_eight_bytes_and_decodes` | red: peak **2 880 000 B = 12 bytes/pixel** (16-bit frame 1.92 MB + RGBA8 0.96 MB) against 1.92 MB accounted → green: **1 402 584 B** row-streamed, **1 383 384 B** Adam7 whole frame (both ≤ 1 920 000 B accounted); pixels exact (`[100, 127, 0x12, 0x70]`), `tile`/`status` unchanged |
| **M25** | `src/header.rs:246-293` (`check_complete`, JPEG branch), `:299` (`find_ff`, 8 bytes at a time), `:317-409` (`Scan`: `read_at` block reader, `marker`, `skip_entropy`), `:411` (`jpeg_has_eoi`) | The JPEG completeness check walks the segments from SOI (length-prefixed segments are skipped by length, entropy-coded data until its next real marker, repeat) and answers "complete" at the first EOI. Trailing bytes after the EOI (MPF preview, motion-photo video, padding) no longer count as truncation; a file that ends before an EOI still answers `E_PARSE "truncated JPEG (no EOI marker): the end of the file is missing"` at `decode`/`tile` time (the check runs in `decode::full`, `open` stays header-only) | `header::tests::m25_jpeg_completeness_accepts_trailing_data_and_refuses_a_missing_eoi` (trailing 300 B + a second JPEG + 100 B; an APP1 whose body contains an embedded `FF D9`; a file cut at 60 %); `tests/audit_v3.rs:140` `m25_a_jpeg_with_trailing_data_after_eoi_decodes` | red: `decode` → `E_PARSE "truncated JPEG (no EOI marker)"` on the phone-photo fixture → green: `decode` 40×20 with the right pixels, `tile` 8×8; the 60 %-cut file still `E_PARSE` (`b_truncated_fixtures_answer_structured_errors_and_exit` green) |
| LOW (a) interlaced over the cap | `src/decode.rs:133-140` (Adam7 needs `frame + output + 1 MiB ≤ cap`), `:210-219` (`FRAME_HEADROOM`, `interlaced_refusal`) | An Adam7 PNG cannot be reduced row by row (`next_row` yields pass rows); it is decoded whole when the 8-bit frame fits the cap, and refused otherwise with a reason instead of averaging the pass rows into a transparent overview | `decode::tests::low_a_an_interlaced_png_reduces_to_its_pixels_not_to_black` (16×12 Adam7 at factor 2), `low_a_an_interlaced_png_past_a_small_cap_is_refused_with_a_reason` (cap 512 B → `E_UNSUPPORTED` "interlaced", cap 2 MiB → 8×6); `tests/audit_v3.rs:172` `low_interlaced_png_over_the_cap_is_refused_with_a_reason_not_an_empty_overview` (13 000×13 000 interlaced header bomb) | red: reduced decode `[0, 0, 0, 0]` where `[200, 0, 0, 255]` stands; service `decode` → `E_PARSE "Corrupt deflate stream. InsufficientInput"` → green: `[200, 0, 0, 255]` / `E_UNSUPPORTED "interlaced PNG over the decode cap: it has no row-streaming decoder"` in **577 µs**, `tile` scale 1 → the plain cap error, service `Active` |
| LOW (b) grey+alpha | `src/decode.rs:334-343` (`Sample::rgba`) | The `channels < 4 → alpha = 255` override is gone; each arm sets its own alpha | `decode::tests::low_b_grey_alpha_keeps_transparency_in_a_reduced_decode` | red: `[100, 100, 100, 255]` → green: `[100, 100, 100, 40]` (reduced and full) |
| LOW (c) XMP before EXIF | `src/header.rs:488-520` (`jpeg_app1_exif`) | An APP1 that is not `Exif\0\0` is skipped like any other segment instead of ending the search | `header::tests::low_c_an_xmp_app1_before_the_exif_app1_does_not_hide_the_orientation`; `tests/audit_v3.rs:206` `low_an_xmp_block_before_the_exif_block_does_not_hide_the_orientation` | red: `orientation_of` → `None`, `open.orientation 1`, 40×20 → green: `Some(6)`, `orientation 6`, 20×40 |
| LOW (d) big-endian TIFF | `src/header.rs:559-565` (`tiff_orientation`) | `little` was `matches!(magic, II* \| MM*)` — true for both byte orders, so `MM` files were read as little-endian; now the byte order comes from the magic and an unknown magic is `None` | `header::tests::low_d_big_endian_tiff_orientation_is_read` (`tiff_with(.., big)` fixture, SHORT values left-justified as TIFF stores them); `tests/audit_v3.rs:230` `low_big_endian_tiff_orientation_is_read` (7×3 `MM` TIFF) | red: `None` / `open.orientation 1` → green: `Some(6)` / `orientation 6`, 3×7 |
| LOW (e) premultiplied downscaling | `src/decode.rs:283-300` (`flush`: `Σ(c·a) / Σa`), `:345-365` (`accumulate` premultiplies), `:392-470` (`fit_to_edge`, `Premultiplied` view, `resize_premultiplied`, `crop_tile`); `src/main.rs:177` (exact-fit resize) | Every downscale is alpha-premultiplied: the streaming box filter sums `c·a` and `a` and divides by `Σa`; `imageops::resize` (which averages channels straight) is fed a `GenericImageView` of 16-bit premultiplied pixels and the result is un-premultiplied. Output stays straight RGBA8 | `decode::tests::low_e_fit_to_edge_and_tiles_are_alpha_premultiplied`, `reduced_decodes_average_premultiplied_alpha`; `tests/audit_v3.rs:264` `low_e_downscaling_is_alpha_premultiplied` (opaque red left half, transparent blue right half; `decode maxEdge 16` and `tile scale 0.5`) | red: edge pixels `[175, 0, 25, 223]`, `[25, 0, 175, 32]`, `[0, 0, 200, 0]` (blue bleeds in) → green: `[200, 0, 0, 223]`, `[200, 0, 0, 32]`, `[0, 0, 0, 0]`; tile edge `[200, 0, 0, 223]` |
| LOW (f) truncated deflate | none | — | `decode::tests::low_f_a_truncated_deflate_stream_is_a_parse_error`, `tests/audit_v3.rs:299` `low_f_a_truncated_deflate_stream_is_a_parse_error_not_empty_data` (IDAT deflate stream cut to 8 bytes, CRC re-computed, IEND kept) | **passed on the pre-fix code** (see below); kept as a regression guard |

Also: `tests/common/mod.rs` gained `png_header_bomb`, `png_rgba16`, `png_interlaced` + `zlib_stored`, `png_cut_deflate`,
`with_xmp_before`, `tiff_big_endian`; `benches/img_bench.rs` passes `DECODE_CAP` to `decode::full`. Of the existing
tests only `decode::tests::streaming_reduced_decode_averages_blocks` changed an expectation: `stream_png(…, 1)` was
refused (`factor must be ≥ 2`) and is now a full-size row-streamed decode (the path 16-bit PNGs take), asserted
as an 8×6 result; the three tests the previous agent had broken (`b_truncated_fixtures_…`,
`unsandboxed_status_reports_…`, `twenty_cycles_have_no_pss_slope`) are green in every run.

## Measured (this box, dev profile, decoders at opt-level 3 as before)

| Measurement | Method | Value |
|---|---|---|
| Peak of `decode::full` on a 600×400 16-bit PNG | `memtag::watched_high` right after `full` (lib unit test, counting allocator) | before **2 880 000 B** (12 B/px: 16-bit frame + RGBA8 copy); after **1 402 584 B** row-streamed, **1 383 384 B** Adam7; accounted 1 920 000 B (8 B/px). The ~440 KB above the 960 000 B RGBA8 result is the `png` crate's inflate/unfilter state and the `BufReader` |
| Interlaced refusal through the supervisor | `Instant` around `decode` in the service test | **577 µs** (13 000×13 000 header bomb; nothing decoded) |
| JPEG EOI scan | `header::check_complete` on the 1 166 350-byte 24 MP fixture, 10 runs, one-off probe (not committed) | **p50 1.67 ms** with `find_ff` (u64 words); 4.28 ms with `iter().position` before that. ≈ 0.7 GB/s, i.e. ~70 ms on a 50 MB motion-photo JPEG, on top of its decode |
| Workspace gate | `cargo fmt -p scode-img -- --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --workspace --no-fail-fast` | clean · clean · **57 passed / 0 failed / 1 ignored** (29 lib unit, 10 `audit_v3`, 12 `img_service`, 6 `lifecycle`; the ignored one is the pre-existing 60 s idle window) |
| Lifecycle suite | `cargo test --test lifecycle` (`twenty_cycles_have_no_pss_slope`, `idle_open_burns_no_cpu…`, EOF exit, sandbox gates, raw-socket status) | gate form green in the baseline run and in every full run after the fix; with `MALLOC_ARENA_MAX=1` (the host-slope assertion switched on) **6 / 0 / 1** (`~/cache/tmp/img-rem-lifecycle-gate2.log`); the 60 s idle window alone green (`img-rem-lifecycle-60s.log`). Two measurement pitfalls met on the way, both mine, neither a regression: a `--include-ignored` run reported a 122.6 KiB/cycle service slope because the 60 s test keeps a *second* service alive and PSS splits the binary's shared pages between live processes (the gate never runs them together); one run under a full box (load 5.0 of 6, another agent's `cargo test --workspace`) had the 5 s idle test off by one voluntary switch (25 → 26, ticks 466 → 466) — the idle path (`main.rs` request loop) is untouched by this pass and the next run was green |

## Protocol (for the doc writer, `scode-ipc/v1` image service)

Shapes are unchanged except where stated. All sizes below are bytes.

**`open` → `{width, height, format, bytes, orientation, decodedBytes, tileMode, decodeCap, supported, reason}`**

- `decodedBytes` is the size a *full* decode of this document is accounted at: `width × height × 8` for a PNG whose
  IHDR bit depth is 16, `width × height × 4` (straight RGBA8) for every other format and for 8-bit-or-less PNGs.
  It was `width × height × 4` for every format before. `decodeCap` is unchanged (536 870 912 = 512 MiB). A host that
  compares `decodedBytes` with `decodeCap` to decide whether native tiles are possible now gets the service's own
  decision; `tileMode` (> 4 Mpx) is unchanged.
- `orientation` is read from the EXIF Orientation tag of the first *Exif* APP1 of a JPEG (an APP1 carrying XMP or
  anything else before it is skipped), of a PNG `eXIf` chunk, of a WebP `EXIF` chunk, or of IFD0 of a TIFF of either
  byte order (before, `MM` TIFFs reported 1). 1 when absent or unreadable; 5–8 swap `width`/`height`.

**Full decode vs reduced vs refused (`decode`, `tile`)**

- `decodedBytes ≤ decodeCap` → full decode (`decode` answers at factor 1; `tile` at every scale crops from it).
- `decodedBytes > decodeCap` and the format is PNG → reduced decode by an integer box filter, alpha-premultiplied
  (see below); `decode` picks `factor = ceil(longEdge / maxEdge)` (≥ 2), `tile` uses 2 at scale 0.5 and 4 at 0.25.
  Consequence of the 8-byte accounting: a 16-bit PNG above 64 Mpx gets reduced tiles and overview only; `tile` at
  scale 1 answers `E_UNSUPPORTED "image exceeds 512 MiB decode cap"` (detail `decodeCap:536870912`), where before
  it decoded the 16-bit frame with up to 1.5 GiB peak.
- Over the cap and not PNG → `E_UNSUPPORTED "image exceeds 512 MiB decode cap"` as before.
- Over the cap, PNG, Adam7-interlaced, and the 8-bit frame (`width × height × 4`) plus the output plus 1 MiB does not
  fit the cap (i.e. above ~128 Mpx) → `decode`, and `tile` at scale 0.5/0.25, answer
  `E_UNSUPPORTED`, message `"interlaced PNG over the decode cap: it has no row-streaming decoder"`,
  detail `"decodeCap:512 MiB"`, without decoding anything (before: a fully transparent overview, or
  `E_PARSE` on a truncated file). `tile` at scale 1 answers the plain cap error as for any over-cap image.
- A 16-bit PNG under the cap decodes through the `png` crate straight to 8 bits (high byte kept, the same
  `STRIP_16` the reduced path always used); `status.decodedBytes` stays the RGBA8 size (`width × height × 4`).

**Pixels**

- Contract unchanged: straight RGBA8, `w*h*4 == payload`, alpha bytes untouched by the decoder.
- Every *downscaled* pixel (`decode` overview below native size, `tile` at scale 0.5/0.25, reduced decodes) is an
  alpha-premultiplied average: a block of pixels with total alpha 0 is `[0, 0, 0, 0]`; a semi-transparent edge pixel
  keeps the colour of its visible neighbours instead of taking the colour stored under transparent pixels
  (before: `[25, 0, 175, 32]` for a red/transparent-blue boundary, now `[200, 0, 0, 32]`).
- A grey+alpha PNG keeps its alpha in reduced decodes (before: 255).
- 1:1 tiles from a full decode are exact copies of the decoded pixels, including the colour stored under alpha 0.

**JPEG completeness (new behaviour at `decode`/`tile` time)**

- A JPEG whose first image ends with an EOI marker opens and decodes whatever follows the EOI (MPF preview, motion-photo
  video, padding). Before, more than 62 bytes after the EOI answered `E_PARSE "truncated JPEG (no EOI marker)"`.
- A JPEG that ends before its first EOI still answers `E_PARSE`, message
  `"truncated JPEG (no EOI marker): the end of the file is missing"`, from `decode` and `tile` (never from `open`,
  which stays header-only). A structurally broken segment answers `E_PARSE "corrupt JPEG: …"`.

**Library API (`scode_img` crate, used by the bench and the tests)**

- `decode::full(file, info, cap)` and `decode::stream_png(file, info, factor ≥ 1, cap)` take the cap;
  `stream_png_reduced` is gone. `memory::check_cap(w, h, cap)`, `memory::cap_error(what, cap)` (message
  `"{what} exceeds {cap} decode cap"`, `{cap}` rendered as `512 MiB` when it is whole MiB, else as `N bytes`),
  `memory::png_limits(cap)`, `memory::Watchdog::with_cap(cap)`, `memory::accounted_bytes(w, h, bytes_per_pixel)`.
- `header::Info` gained `pub png: Option<PngHeader { bit_depth, color_type, interlaced }>` and
  `bytes_per_pixel()`, `fits_cap(cap)`; `decoded_bytes()` now uses `bytes_per_pixel()`.
- `decode::resize_premultiplied(image, w, h)` is the only resampler; `fit_to_edge` and `crop_tile` use it.

Compatibility: wire frames are byte-compatible; the only observable differences for an existing host are the
`decodedBytes` value for 16-bit PNGs, the two new/changed error messages above, the orientation of big-endian TIFFs
and XMP-first JPEGs, and premultiplied edge pixels in downscaled replies.

## Not reproduced / disproved

- **LOW (f) "truncated deflate returns empty data without EOF"**: both tests passed on the untouched tree.
  `decode::tests::low_f_a_truncated_deflate_stream_is_a_parse_error` — `full` and `stream_png_reduced(2)` on a
  64×48 PNG whose IDAT deflate stream is cut to 8 bytes (chunk length and CRC re-computed, IEND kept) both answer
  `E_PARSE`; service-level `low_f_a_truncated_deflate_stream_is_a_parse_error_not_empty_data`:
  `decode` → `E_PARSE "decode: Format error decoding Png: Corrupt deflate stream. InsufficientInput"`,
  `tile` → `E_PARSE` (`~/cache/tmp/img-rem-red-svc-final.log`). A first version of the fixture had a wrong CRC and
  passed for the wrong reason (`CRC error`); it was fixed before the red run was recorded. No code changed for (f);
  the tests stay as guards. (The same LOW is listed for `scode-archive`, where it was fixed in
  `audit-v3-fix-img-archive.md`; for img the `png` crate already refuses the short stream.)
- The previous agent's red log (`img-red4.log`) showed `low_an_xmp…` passing: its fixture put the EXIF APP1 before the
  XMP one. With the XMP segment first (the order the LOW describes) the test is red on the untouched tree.

## Follow-ups (outside this scope, or decisions already taken)

1. **Docs**: `docs/ARCHITECTURE-EXTENSIONS.md` §5 has no img operation table yet; the Protocol section above is written
   to be pasted in (doc owner, F4).
2. **16-bit TIFF and the general double buffer**: `image`'s TIFF decoder also produces 16-bit buffers (8 B/px) before
   the RGBA8 copy, so a 16-bit TIFF up to 64 Mpx peaks at 12 B/px; the new `decoder.total_bytes() > cap` guard
   refuses it only above 64 Mpx and the watchdog catches the rest after the fact (as it did before this pass). The
   header does not read `BitsPerSample`; M24 was scoped to PNGs. Same class, smaller factor (7 B/px instead of 4)
   for 8-bit RGB PNG, JPEG, WebP-without-alpha and RGB TIFF decodes above ~73 Mpx: the decoder buffer plus the RGBA8
   copy exceeds the cap the watchdog checks only after the decode. Fix shape: convert row by row into RGBA8 the way
   `stream_png` now does, or account `decoder bytes + 4`.
3. **`fit_to_edge` transient**: `imageops::resize` builds a `width × maxEdge × 16 B` float intermediate
   (≈ 380 MiB for a 11 585-px-wide image at `maxEdge` 2048) on top of the kept decode; not changed here (the LOW was
   about premultiplication). A row-wise two-pass resampler in this crate would remove it.
4. **16-bit PNG native tiles above 64 Mpx**: with the row-streamed decode the real peak for a 16-bit PNG is
   4 B/px, so the 8 B/px accounting is conservative by design (owner decision); relaxing it to 4 B/px would give
   64–128 Mpx 16-bit PNGs native tiles with no code change beyond `Info::bytes_per_pixel`.
5. **`status` / `open` do not expose `bitDepth`/`interlaced`**: a host that wants to warn before asking for an
   interlaced overview over the cap has no field for it today; the refusal arrives on `decode`/`tile` in < 1 ms.
