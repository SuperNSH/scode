# W95 WS4b — `services/scode-img`: C3 tiled renderer for oversized / exotic images (id `img`)

| | |
|---|---|
| Status | done — all gates green (one measurement caveat on the host-PSS slope, measured and explained below) |
| Owner | WS4b subagent (pi `zai/glm-5.4` thinking low, terminal `img`); orchestrator `t1d7` |
| Last updated | 2026-12-23 |
| Depends on | `/home/thragg/cache/scode-brief-img.md`; `docs/ARCHITECTURE-EXTENSIONS.md` §1 (3/5/6), §2 C3, §4, §5.2, §6.3, §7.1, §8; `crates/scode-service` (WS2, `research/notes/core-service.md`); `crates/scode-app/src/classify.rs` (WS1) |
| Branch / worktree | `core/img` @ `/home/thragg/nsh/scode-wt-img` (cut from `master` `5b3d5a8`) |

Verified = read/run on this box; assumed = not measured. Every number below comes from the commands in
§Commands (`CARGO_TARGET_DIR=$HOME/cache/img-target`, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`,
`TMPDIR=$HOME/cache/tmp`, `bash ~/cache/scode-build-guard.sh` before every cargo invocation; box shared
with other building agents).

## What landed (exact paths)

| Path | Content |
|---|---|
| `services/scode-img/Cargo.toml` | own workspace (`members = [".", "vendor/memtag"]`), `[lib] scode_img` + `[[bin]] scode-img`, `[[bench]] img_bench`, `[profile.release] opt-level=3, lto="thin"`, `[profile.dev.package."*"] opt-level=3` (decoders at opt-level 0 are an order of magnitude slower and would dominate every test) |
| `services/scode-img/Cargo.lock` | own lock (82 entries; the root `Cargo.lock`/`Cargo.toml`/`crates/` are untouched — `git diff 5b3d5a8 -- Cargo.lock Cargo.toml crates` is empty; `master` itself moved on through other workstreams' merges while this branch was cut from `5b3d5a8`) |
| `services/scode-img/.gitignore` | `target/` |
| `services/scode-img/vendor/memtag.rs` | darkline `crates/core/src/memtag.rs` **verbatim** (`c4c4f8e`, sha256 `8f952f05e37639b6cbaba79195610837ed492deb2c4b4da68e38f695c50505fe`, 161 LOC, no byte changed — `cargo fmt --all` reports diffs only in this file, so fmt runs as `cargo fmt -p scode-img`) |
| `services/scode-img/vendor/memtag/Cargo.toml` | the vendored file as its own crate (`[lib] path = "../memtag.rs"`, MIT OR Apache-2.0). why: `#![forbid(unsafe_code)]` is crate-root scoped and cannot be relaxed for a submodule, so the `unsafe impl GlobalAlloc` must live in another crate; `src/` stays at `forbid` |
| `services/scode-img/src/lib.rs` | `#![forbid(unsafe_code)] #![deny(missing_docs)]`, `pub mod decode/header/memory/tiles` |
| `services/scode-img/src/main.rs` | binary: `--sandbox [json]` → `LinuxSandbox.apply(&SandboxPolicy { font_dirs: vec![], .. })` **before reading byte 0** → `#[global_allocator] memtag::Counting` → `child::document()` → `scode_service::child::run(ImgService)` (synchronous loop; `child::run_concurrent` does not exist on this branch's `master`, `crates/scode-service/src/child.rs` has `run`/`run_with`/`run_on` only — not added, WS3 owns that crate) |
| `services/scode-img/src/header.rs` | `Format` (names = `scode_app::classify::ImageFormat` serde variants: `Png Jpeg WebP Gif Ico Bmp Tiff Psd Exr Heic Avif Other`; imagesize 0.15 has no raw/AVIF variant, `Heif(Av1)` → `Avif`), `Info`, `read_head` (≤ 64 KiB via `read_at`, cursor untouched), `inspect` (`E_PARSE "not an image (magic …)"`), `orientation_of` (JPEG APP1 / PNG `eXIf` / WebP VP8X `EXIF` / TIFF IFD0 tag 0x0112, all from the head), `check_complete` (JPEG EOI, GIF trailer, WebP RIFF length) |
| `services/scode-img/src/memory.rs` | `HEADER_MAX = 64 KiB`, `DECODE_CAP = 512 MiB`, `TILE_MODE_PIXELS = 4 Mpx`, `TILE = 512`, `MAX_EDGE_LIMIT = 4096`, `decoded_bytes` (checked u64), `check_cap`, `cap_error` (`E_UNSUPPORTED "… exceeds 512 MiB decode cap"`, detail `decodeCap:…`), `Watchdog` (`memtag::watch()` / `watched_high()` between streaming steps), `memtag_report` |
| `services/scode-img/src/decode.rs` | `full` (image 0.25, `Limits::max_alloc = cap`, first frame, orientation applied, straight RGBA8), `stream_png_reduced` (png 0.18 `next_row`, integer box filter, one source row + one accumulator + output, watchdog between row blocks, floor(w/k) × floor(h/k)), `fit_to_edge`, `crop_tile` (1:1 crop when the decode is already at the tile's factor; otherwise source-rect crop + Triangle resample), `reduced_possible` |
| `services/scode-img/src/tiles.rs` | `Scale {1, 0.5, 0.25}`, `Rect`, `Tile`, `device_extent`, `plan_tiles` (pure: 0 % overscan, edge-clipped, viewport-intersecting only, row-major), `clip_to_image` |
| `services/scode-img/tests/common/mod.rs` | fixtures generated in-test (PNG bomb by hand with CRC32, 6 000×4 000 JPEG pattern with solid 512² corner/centre blocks, RGBA PNG, EXIF-6 JPEG, WebP, GIF, strips TIFF via image, **handcrafted tiled TIFF**, HEIC/AVIF `ftyp`+`meta/iprp/ipco/ispe` headers, PSD header, truncation), supervisor helpers, PSS/counter readers |
| `services/scode-img/tests/img_service.rs` | 12 tests through the real `Supervisor` (fixture on fd 0, `launch.sandbox = true`) |
| `services/scode-img/tests/lifecycle.rs` | 5 tests + 1 `#[ignore]`d 60 s variant |
| `services/scode-img/benches/img_bench.rs` | divan: `open_header_100mp`, `decode_fit_2048_24mp_jpeg`, `tile_512_24mp_scale1`, `decode_fit_2048_tiff_tiled`; `SCODE_IMG_P95=1` = 30-sample p50/p95 pass |
| `THIRD_PARTY_NOTICES.md` | 4 rows: darkline `memtag.rs` (code, verbatim), OwlCommander preview caps (idea), comonad header guard (idea), decoder crates (dependency) |

Commits on `core/img`: `e397904` feat (workspace, memtag, header/decode/tiles/memory, 14 unit tests) →
`8a27cf1` test (service + lifecycle suites) → `4ad175b` feat (lib target + bench) → notices/note commit.

## Operations (wire)

`Op` has no `decode`/`tile` variants on this branch (`crates/scode-service/src/wire.rs`, WS2-owned, not edited), so
they travel as `{"custom":"decode"}` etc. (`Op::Custom`). Every reply obeys the pixel contract (`w*h*4 == payload_len`,
straight RGBA8, alpha bytes untouched; `image` never premultiplies and nothing here premultiplies).

| op | params | result |
|---|---|---|
| `open` | `{}` | `{width, height, format, bytes, orientation, decodedBytes, tileMode, decodeCap, supported, reason}` — header only, width/height **oriented** (5–8 swap), `format` = classify's `ImageFormat` variant name so the host matches what `scode_app::classify` told it; `width`/`decodedBytes` `null` when the header did not fit in 64 KiB |
| `decode` | `{maxEdge?: 2048 (1..=4096), shm?: bool}` | overview, long edge ≤ `maxEdge`, aspect kept, never upscaled; `{width, height, sourceWidth, sourceHeight, maxEdge, scale, reduced}` + `inline` or `shm` (`child::shm_answer`, slot counter) |
| `tile` | `{x, y, w?: 512 (≤ 512), h?: 512, scale?: 1 \| 0.5 \| 0.25, shm?: bool}` | the device-pixel tile, clipped to the image edge; entirely outside → `E_PARSE "tile outside image"`; `{x, y, w, h, scale, scaledWidth, scaledHeight}` |
| `tiles` | `{scale?, viewport?: {x,y,w,h}}` | `{tiles: [{x,y,w,h}], scale, scaledWidth, scaledHeight}` — the pure plan, for hosts that want the service's grid |
| `status` | `{}` | `{memtag: report(), decoded, decodedBytes, threads, threadsMeasured}` |
| `close` | `{}` | `{closed: true}`; drops the decode and the header (fd 0 stays, `open` again works) |
| anything else | | `E_UNSUPPORTED "unknown op …"` / `"op … is not an image operation"`; `decode`/`tile` before `open` → `E_PARSE "no document open"` |

Decode strategy (brief: "whole-image decode once per `open`, kept only while the panel is open — that is the
document, not a cache"): `decoded: Option<{rgba, factor}>` lives in the dispatch and is dropped by `close`, by a
new `open`, or by EOF. Full decode iff `w*h*4 ≤ 512 MiB` (checked from the header, u64); over the cap only the
row-streaming PNG reduction (`factor = ceil(longEdge / maxEdge)` for `decode`, exactly 2 or 4 for `tile`), which
never holds full-resolution pixels; JPEG/TIFF/WebP/GIF over the cap → `E_UNSUPPORTED` cap. Tiles at 0.5/0.25 from a
full decode are a source-rect crop (`x·k .. (x+w)·k`) resampled to `w × h`; from a reduced decode a 1:1 crop.
Animated GIF/WebP → first frame (documented; `ImageReader::into_decoder` never uses the animation decoders).

## Dependencies and licenses (every LICENSE file read in the registry cache)

| Crate | Pin | License (files read) | Decision |
|---|---|---|---|
| `scode-service` (path, `default-features = false`, `features = ["sandbox"]`) | workspace | Apache-2.0 (repo) | used: `child::run/document/sandbox_arg/shm_answer`, `LinuxSandbox`, `SandboxPolicy`, `ipc::*` |
| `scode-proto` (path) | workspace | Apache-2.0 | `ScodeResult`, `ErrorCode` |
| `image` | `=0.25.10`, `default-features = false`, `features = [png jpeg webp gif bmp ico tiff]` | MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`) | **linked**. default features off: no `rayon` (0 threads beyond main — measured `threads = 1`), no `avif`/`hdr`/`exr`/`ff`/`dds`/`pnm`/`tga`/`qoi` |
| `png` | `=0.18.1` | MIT OR Apache-2.0 | **linked** (already image's dep; direct for the row-streaming path). Its `zlib-rs` feature stays off |
| `zune-jpeg` (transitive via image) | 0.5.17 | MIT OR Apache-2.0 OR Zlib (`LICENSE-MIT/APACHE/ZLIB`) | linked transitively; **not used directly**: evaluated for decode-time scaling — 0.5.17 has none (`src/decoder.rs:2704` documents `set_max_width`, `src/headers.rs:399-400` refuses the image with it; `Cargo.toml` features are `x86 neon std` only) |
| `tiff` (transitive) | 0.11.3 | MIT (`LICENSE`) | linked; **no per-tile decode API** in 0.11.3 (`src/decoder/mod.rs` exposes `tile_count` only, no `read_tile`), so tiled TIFFs are whole-decoded like strips (brief: "if its API allows" — it does not) |
| `imagesize` | `=0.15.0` | MIT (`LICENSE`) | linked (same pin as classify) |
| `memtag` (vendored) | path | MIT OR Apache-2.0 | linked as the global allocator |
| `serde`, `serde_json` | 1.0 | MIT OR Apache-2.0 | linked |
| dev: `divan` 0.1.21, `tempfile` 3.27.0 | — | MIT OR Apache-2.0 | tests/benches only |
| `psd` | 0.3.5 | MIT/Apache-2.0 (crates.io version metadata; `psd-0.3.5/LICENSE-MIT` + `LICENSE-APACHE` read after downloading the crate to `$TMPDIR`) | **refused**: `Psd::from_bytes` decodes every layer eagerly (`src/lib.rs:86`, `rgba()` at `:269`) so `open` could not stay header-only, and the crate has 6 `unwrap()`/`expect()`/`panic!` sites on its decode paths (`grep -c` over `src/*.rs`, e.g. `psd_channel.rs`, `sections/image_data_section.rs`); PSD → `supported: false`, reason "no header-only PSD decoder", dimensions from `imagesize` |
| `rawler` | 0.8.0 | not read | **refused without building**: brief allows it "only if it builds within your budget"; the box has 11 GiB / no swap shared by four building agents, and RAW is a "reserved, not produced by the current header reader" format in classify (`ImageFormat::Raw` is never constructed) |
| HEIC / AVIF decoders | — | — | **refused**: no MIT/Apache-2.0 pure-Rust decoder exists (`libheif-rs` is LGPL via bindgen; `heic` crates wrap it). `open` → `supported: false`, reason "no permissive decoder", dimensions from `imagesize` (`Heif(Hevc)` → `Heic`, `Heif(Av1)` → `Avif`); `decode`/`tile` → `E_UNSUPPORTED` |

Full linked set (default target, normal+build+dev, `cargo tree -e normal,build,dev`): 71 crates, every one MIT
and/or Apache-2.0 (Apache-2.0 chosen where dual; `moxcms`/`pxfm` BSD-3-Clause OR Apache-2.0, `zerocopy` BSD-2 OR
Apache-2.0 OR MIT, `memchr`/`byteorder-lite` Unlicense OR MIT, `seccompiler` Apache-2.0 OR BSD-3). `zlib-rs`
(Zlib only) appears in `Cargo.lock` as flate2's weak dependency (`zlib-rs?/std`) and is **not built or linked**
(`cargo tree --target all -i zlib-rs` → "nothing to print"; the build graph has no `zlib`/`libz` crate).

## Commands and counts

| Command (inside `services/scode-img`) | Result |
|---|---|
| `cargo test --workspace` (`MALLOC_ARENA_MAX=1` set for the lifecycle host-slope assertion, see residual R1) | **31 passed / 0 failed / 1 ignored**: 14 unit (`scode_img`), 12 `img_service`, 5 `lifecycle`; the ignored one is the 60 s idle variant |
| `cargo test --workspace --test lifecycle -- --ignored` | 60 s idle: 1 passed (ticks 297 → 297, voluntary switches 13 → 13) |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean |
| `cargo fmt -p scode-img -- --check` | clean (`cargo fmt --all -- --check` differs only in the verbatim `vendor/memtag.rs`: 4 hunks) |
| root: `cargo check --workspace` (`CARGO_TARGET_DIR=$HOME/cache/img-root-target`) | `Finished` in 8.62 s; root `Cargo.lock`/`Cargo.toml` unchanged |
| `cargo bench` (release) + `SCODE_IMG_P95=1 cargo bench` | see §Measured |

## Measured (this box, shared with other agents' builds; `--release` for the bench, dev profile with opt-level 3 for the decoders in tests)

| Measurement | Method | Value |
|---|---|---|
| `open_header_100mp` (PNG bomb 10 000×10 000, `inspect` on the 60-byte head) | divan median / 30-sample p95 | **p50 49.5 ns, p95 5.6 µs** (fastest 39.5 ns; the p95 tail is the first-touch of `imagesize`'s reader) |
| `open` through the supervisor on the 100 MP bomb | `Instant` around `request("open")` | asserted `< 50 ms` (test `a_png_bomb_answers_from_the_header_and_never_hangs`; value not printed) |
| `decode_fit_2048_24mp_jpeg` (6 000×4 000 JPEG q95, full decode + Triangle resize) | divan median / p95 pass | **p50 407 ms, p95 434 ms** (divan fastest 375 ms, slowest 1.07 s while another build was running) |
| `tile_512_24mp_scale1` (crop from the kept 24 MP decode) | same | **p50 0.30 ms, p95 0.50 ms** |
| `decode_fit_2048_tiff_tiled` (4 096×3 072 uncompressed tiled TIFF, full decode + resize) | same | **p50 348 ms, p95 377 ms** |
| service PSS with a 24 MP image open (tile at scale 1 decoded, before `close()`), 20 cycles + 4 warm-ups | `/proc/<pid>/smaps_rollup` `Pss:` | **98 606 – 98 849 KiB (96.3 – 96.5 MiB)** against the 100 MiB budget (91.6 MiB of it is the decoded RGBA8) |
| service PSS slope over 20 open → decode → tile → close cycles | least squares | **−0.7 … +22.8 KiB/cycle** (3 runs; budget ≤ 64) |
| host PSS slope after reap, 20 cycles | least squares | **109 KiB/cycle** default glibc, **5.4 KiB/cycle** with `MALLOC_ARENA_MAX=1` (see R1); the test asserts ≤ 64 only when `MALLOC_ARENA_MAX` is set |
| idle-open 5 s (after open + decode + tile) | `/proc/<pid>/stat` utime+stime, `/proc/<pid>/status` voluntary_ctxt_switches | **0 ticks, 0 voluntary switches** (292 → 292, 12 → 12) |
| idle-open 60 s (ignored test) | same | **0 ticks, 0 voluntary switches** (297 → 297, 13 → 13) |
| threads of the service | `/proc/<pid>/status` `Threads:` after a full decode | **1** |
| EOF → exit 0 | raw `Command` spawn, `shutdown(Write)`, `wait()` | **1.1 ms** unsandboxed, **1.5 ms** with `--sandbox` (budget < 250 ms) |
| sandbox ordering | `--sandbox not-a-json-policy` with stdout = pipe → exit 1 `"Socket operation on non-socket"` before fd 0 is touched; `status.threadsMeasured = false` under the empty Landlock ruleset (`/proc/self/status` denied), `true` unsandboxed | verified |

Test coverage against the brief's list (all in `tests/img_service.rs` unless noted): (a) `a_png_bomb_answers_from_the_header_and_never_hangs`
+ `a2_over_cap_bomb_is_refused_from_the_header`; (b) `b_truncated_fixtures_answer_structured_errors_and_exit` (process
gone asserted with `/proc/<pid>` after `close`); (c) `c_exif_orientation_6_is_reported_and_applied`; (d)
`d_straight_alpha_is_preserved` (alpha byte 128 on `decode` and `tile`); (e) `e_tiles_of_a_24mp_jpeg_have_the_expected_content`
(four corners + centre, edge clipping to 368×416, scale 0.5, outside → `E_PARSE`); (f) `f_shm_bytes_equal_the_inline_bytes`
(sealed memfd read back and compared byte-for-byte; pixel contract checked on every reply by `assert_contract`);
(g) `g_exotic_headers_report_dimensions_but_are_not_decoded`; (h) `h_non_image_is_a_parse_error`; plus WebP/GIF/tiled-TIFF
first frame, `close`/re-`open`, `status`, param validation, strips TIFF with the IFD at the end. Unit tests:
header (bomb, EXIF in all four containers, non-image), decode (straight alpha, box-filter reduction incl. partial
bottom block, tiles from full and reduced decodes, fit), tiles (0 % overscan, edge clipping, viewport selection,
clipping a request, scale parsing), memory (checked cap math, watchdog tracks a real 8 MiB allocation).

## Deviations from the brief (all forced by facts on this branch)

| # | Brief says | Implemented | Why |
|---|---|---|---|
| D1 | `tile` at scale 1 on the 100 MP bomb → `E_UNSUPPORTED` (cap) | 100 MP = 400 000 000 B < 512 MiB, so the bomb is under the cap: `tile` → `E_PARSE` (truncated IDAT); the cap refusal is proven with a 136.5 MP bomb (13 000×10 500 = 546 000 000 B) in `a2_…`: `tile` scale 1 → `E_UNSUPPORTED`, `decode {maxEdge: 2048}` takes the streaming path and answers `E_PARSE` on the truncated data | the two brief rules ("decodedBytes = 400 000 000" and "cap at 512 MiB") cannot both produce a cap error at 100 MP |
| D2 | `decode`/`tile` as op names | `Op::Custom("decode")` / `("tile")` (+ `("tiles")` for the plan) | `crates/scode-service/src/wire.rs` `Op` has no such variants and WS2 owns that crate |
| D3 | `vendor/memtag.rs` verbatim inside the binary | verbatim file + `vendor/memtag/Cargo.toml` crate | `#![forbid(unsafe_code)]` cannot be relaxed for a module; the vendored `unsafe impl GlobalAlloc` needs its own crate so `src/` never relaxes `forbid` |
| D4 | "for tiled TIFFs use the `tiff` crate's per-tile decode if its API allows" | whole decode | `tiff` 0.11.3 has no public tile read (`decoder/mod.rs` exposes `tile_count` only) |
| D5 | "for JPEG at scale 0.5 / 0.25 use decode-time scaling" | crop + Triangle resample from the full decode | `zune-jpeg` 0.5.17 has no DCT scaling (see table) |
| D6 | "live allocation watchdog … between decode steps where the API allows" | `memtag::watch`/`watched_high` between row blocks of the streaming path and after a full decode; `memtag` exposes only a formatted `report()` otherwise | `image` decoders are single-call; there is no step boundary inside them |
| D7 | "PSD (`psd` crate — check license/API)" | refused (table) | eager decode + panics on malformed input; `open` must stay header-only |
| D8 | `cargo fmt --all -- --check` | `cargo fmt -p scode-img -- --check` | the verbatim file is excluded (brief: "vendored memtag.rs excluded from reformatting if it would change") |
| D9 | layout has `src/main.rs` only | `src/lib.rs` added | tests and benches need to link the core; `#![deny(missing_docs)]` is inert in a binary crate |
| D10 | `child::run_concurrent` if it exists | `child::run` (synchronous) | not on this branch |

## Residuals

- **R1 (host side, not `scode-img`)**: with default glibc malloc the *host* test process grows ~109 KiB/cycle
  after each reap; `MALLOC_ARENA_MAX=1` drops it to 5.4 KiB/cycle. Cause: every `ProcessSupervisor` reader
  thread receives the 1 MiB tile payloads in its own glibc arena, and glibc keeps arenas (and their touched
  pages) after the thread exits — resident bytes, not live bytes. Service PSS slope is ≤ 23 KiB/cycle either way.
  Worth a line in `research/notes/core-service.md`; the lifecycle test asserts the host slope only when
  `MALLOC_ARENA_MAX` is pinned and prints the reason otherwise.
- **R2**: a TIFF whose IFD sits past the first 64 KiB (the `tiff` crate's own encoder writes image data first)
  opens with `width`/`height` = `null`, `supported: false`, reason "dimensions not within the first 64 KiB"
  (`j2_strips_tiff_with_the_ifd_at_the_end_reports_unknown_dimensions`). Same limitation as
  `scode_app::classify` (64 KiB head); a seekable `imagesize::reader_size` over fd 0 would lift it at the cost of
  the 64 KiB rule — owner decision.
- **R3**: `status.threads` is `1` with `threadsMeasured: false` under the sandbox (the empty Landlock ruleset denies
  `/proc/self/status`); the measured value comes from the lifecycle test reading `/proc/<pid>/status` from outside.
- **R4**: PNG 16-bit and palette inputs are reduced to 8-bit RGBA (`EXPAND | STRIP_16 | ALPHA`) on the streaming
  path; `image`'s full decode also yields 8-bit RGBA. 16-bit output is not part of the RGBA8 contract.
- **R5**: the box was shared with other agents' builds during the bench (`slowest` 1.07 s vs `fastest` 375 ms for the
  JPEG overview); the p50/p95 numbers above are from the `SCODE_IMG_P95=1` pass, which ran while no other cargo
  process was active (`pgrep -x cargo` checked before, not during) — treat p95 as an upper bound.
