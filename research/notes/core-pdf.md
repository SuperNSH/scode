# core-pdf — `services/scode-pdf`: C3 PDF viewer service on darkline `reader-core` (WS3, `id=pdf`)

| | |
|---|---|
| Status | done (residuals below; two deviations from the brief's letter, both deliberate) |
| Owner | subagent `pdf` (pi `zai/glm-5.4`, terminal `t1d7` orchestrator) |
| Last updated | 2026-12-23 |
| Depends on | `docs/ARCHITECTURE-EXTENSIONS.md` §1 (3/5/6), §2 C3, §3, §5.2, §5.3, §6.3, §7.2, §9 #59; ADR-0006; PRD 110; `/home/thragg/cache/scode-brief-pdf.md`; `research/notes/core-service.md` (host crate); `research/notes/ext-survey/darkline.md` |
| Branch / worktree | `core/pdf` @ `/home/thragg/nsh/scode-wt-pdf` (cut from `master` `0d58062`, after WS2 merged) |

Verified = read/run on this box; assumed = not measured. All numbers below come from the commands in
§Commands with `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/pdf-target`, `CARGO_BUILD_JOBS=2`,
`CARGO_PROFILE_DEV_DEBUG=0`, `bash ~/cache/scode-build-guard.sh` before every cargo invocation, never
`/tmp`. Two other agents (vim, archive) were building on the box during the runs.

## What landed (exact paths)

| Path | Content |
|---|---|
| `services/scode-pdf/Cargo.toml`, `Cargo.lock`, `.gitignore` | **separate workspace** (`members = ["reader-core", "reader-export", "."]`, `exclude = ["vendor", "fuzz"]`, `rust-version = "1.100"`, `license = "MIT OR Apache-2.0"`); `[patch.crates-io]` for the 9 vendored crates the build uses; `[profile.release] opt-level = 3, lto = "thin"`; `[profile.dev.package."*"] opt-level = 1` (the ≈130 k LOC of vendored decoders are unusable at 0; our own crates stay at 0). The root `Cargo.lock` is untouched (`git status` clean for it). |
| `services/scode-pdf/LICENSE-MIT`, `LICENSE-APACHE` | darkline's licence files, verbatim |
| `services/scode-pdf/VENDOR.md` | provenance (`c4c4f8e` v1.5.1), licences, **every** file removed or changed and why |
| `services/scode-pdf/vendor/` | `hayro-{syntax,interpret,font,cmap,jbig2,jpeg2000}`, `zune-jpeg`, `vello_cpu`, `vello_common`, `vello_shaders` — the patched sources (unchanged) with the original `.patch` beside each. Not vendored: `vello` (GPU), `p12-keystore`, `pkcs12`, `pdf3d`, `ocr*`, `ops`, `scan`, `sign`, `render-gpu`, `ink*`, `js`, `mcp`, `plugins*`, `rune-view`, `view-core`, `mobile-view`, `i18n`, `log`, `rust-toolchain.toml` |
| `services/scode-pdf/reader-core/` | adapted `crates/core` (VENDOR.md: 4 modules deleted, 12 files changed, tests kept at 99) |
| `services/scode-pdf/reader-export/` | adapted `crates/export` (default features only: Markdown + plain text) |
| `services/scode-pdf/src/main.rs` | `scode-pdf` binary: `--sandbox` → `LinuxSandbox.apply(SandboxPolicy { font_dirs: [], .. })` **before reading byte 0** → `#[global_allocator] memtag::Counting` → budgets → `child::run_concurrent(PdfService)`; exit 0 on EOF |
| `services/scode-pdf/src/lib.rs` | `#![forbid(unsafe_code)] #![deny(missing_docs)]`; modules below |
| `services/scode-pdf/src/service.rs` | `PdfService` (`Dispatch`): op routing, param parsing (`E_PARSE` on bad params), `reader_error` mapping (`Cancelled → E_CANCELLED`, `Io → E_IO`, `Unsupported → E_UNSUPPORTED`, everything else `E_PARSE` with the engine's code and message), no bitmap/tile cache (a render's bitmap goes into its reply and nowhere else) |
| `services/scode-pdf/src/open.rs` | `open { password? }` from `child::document()` (fd 0 only, never a path) → `{ pageCount, pages: [{w,h}], exactSizes, outline (≤ 200 entries, depth-first, `outlineTruncated`), encrypted, info, repairs, ms }`; an encrypted document without a password is `ok { encrypted: true, pageCount: null }` and the next `open { password }` retries; `outline { offset?, limit? }` |
| `services/scode-pdf/src/render.rs` | `render { page, scale, tile: {x,y,w,h} \| null, shm? }` → straight RGBA8 via `Document::render` (never `render_into`), reply `{ page, w, h, scale, tile, truncated, provisional, ms }` + `PixelSource::Inline{w,h}` or `shm_answer` (sealed memfd, monotonic `slot`); scale must be finite in (0, 64], tiles 1..=512 px a side and clamped to the page (a tile starting outside it is `E_PARSE`) |
| `services/scode-pdf/src/tiles.rs` | `plan_tiles(page, scale, viewport) -> Vec<PixelRect>` (pure): `TILE = 512`, `WHOLE_PAGE_MAX_PX = 2 000 000`, `whole_page_fits`, `page_pixels`; 5 unit tests |
| `services/scode-pdf/src/text.rs` | `text { page, offset?, layout? }` → `{ i, c, quad: [x0,y0,x1,y1,x2,y2,x3,y3], size }` per char in page space, 480 chars a reply with `next`; `layout: true` → words + lines (ranges + boxes); `select { page, rect }` → reading-order text whose glyph centres lie in the rect (`text_range`), ≤ 48 KiB |
| `services/scode-pdf/src/search.rs` | `find { query, case?, regex?, max? ≤ 10 000, cursor? }` → `FindRequest { threads: 2, build_index: false, max_matches }`, text index budget 32 MiB; **paged**: 100 matches a reply `{ page, range: [start, end], preview }`, `total` = offsets kept (≤ max), `found` = matches in the document, `truncated`, `next`; a session is kept for `cursor` |
| `services/scode-pdf/src/export.rs` | `export { pages?, format: "markdown" \| "text", cursor? }` → `reader_export::export` once (`Options { threads: 2, .. }`, no images) into a session, then 48 KiB chunks `{ text, next, total, failedPages, blocks, ms }` |
| `services/scode-pdf/src/memory.rs` | `install_budgets` (display list B/2 = 64 MiB, glyph B/16 = 8 MiB, text index B/4 = 32 MiB, B = 128 MiB); `CAP_BYTES = 512 MiB` checked before every op and by a per-op watchdog thread (25 ms poll, joined before the reply) that sets the op's cancel token → `E_CANCELLED "memory cap"`; `Guard` registers the op's `CancelToken` with the child loop's `CancelHook`; `status {}` → `{ pageCount, memtag, liveBytes, peakBytes, gen, threads }` |
| `services/scode-pdf/src/pdfgen.rs` | test-document generator (Letter pages with a heading and paragraphs, a dense page, a 1 M-node page tree) |
| `services/scode-pdf/tests/{seeds,fault,render,text_search_export,lifecycle}.rs`, `tests/common/mod.rs`, `tests/fixtures/` | the suites below; fixtures = 14 seeds (132 KiB) + `cyclic_page_tree.pdf`, `huge_mediabox.pdf`, `recursive_xobject.pdf` |
| `services/scode-pdf/benches/pdf_bench.rs` | divan `open_300_pages`, `render_letter_1x`, `render_tile_512_3x`, `text_page`, `find_300_pages` + a 40-run p50/p95 survey printed before divan |
| `services/scode-pdf/fuzz/Cargo.toml`, `fuzz/fuzz_targets/pdf_open_render.rs` | cargo-fuzz target: bytes → `open` + `render` page 1 + `text_page` under the budgets |
| `crates/scode-service/src/child.rs` (+ `Cargo.toml` rustix `event`/`pipe` features, `src/lib.rs` doc), `crates/scode-service/tests/child_concurrent.rs` | `run_concurrent`, `run_concurrent_on`, `CancelHook`, `Tracked`, `Dispatch::set_cancel_hook` |
| `THIRD_PARTY_NOTICES.md` | 7 new rows (reader-core, reader-export, memtag, hayro ×6, zune-jpeg, vello ×3, the 14 seeds) |

### Design facts worth knowing

- **Concurrent loop** (`child::run_concurrent_on`): the main thread `poll()`s the socket and a wake pipe
  (`rustix::event::poll`, `rustix::pipe::pipe_with(CLOEXEC|NONBLOCK)`: safe, no libc). `Op::Cancel` is answered
  at once (`{ cancelled: n }`, n = in-flight cancellers fired) and never reaches the worker; every other request
  goes through an `mpsc` channel to **one** worker thread spawned on the first request (blocked in `recv`:
  0 wakeups), which runs `Dispatch::call` under `catch_unwind` and posts the `Answer` back; the main thread
  writes every frame. On EOF the sender is dropped, the worker exits, and the main thread joins it unless a job
  is still running (then the process just exits). `run_on` is unchanged.
- **Cancellation semantics** (`CancelHook`): `cancel { gen }` marks every generation `≤ gen` cancelled
  (`params.gen`, else the request's own `gen`), fires the cancellers registered for in-flight work of those
  generations, and the worker refuses to *start* a request of a cancelled generation (`E_CANCELLED "cancelled
  before start"`). **The host must `bump_gen()` after a cancel** before its next request — the same sequence
  §5.2 already prescribes (`cancel(gen)` then new work at the new gen). `cancel { gen: N }` does not touch work
  of generations `> N`.
- **Memory cap is memtag-only**: cgroup v2 `memory.max` is `E_UNSUPPORTED` on this box (`EBUSY` on
  `subtree_control`, measured in `core-service.md`), so the 512 MiB cap is the counting allocator's live total,
  read before each op and polled every 25 ms by a watchdog thread that exists only for the op's duration
  (joined before the reply; idle thread count stays 2). reader-core's `CancelToken` is an `Arc<AtomicBool>`
  with a private field, so the cap cannot be evaluated *inside* reader-core's own `is_cancelled()` polling; the
  watchdog setting the token is the equivalent (cancellation lands within 25 ms of the cap being crossed).
- **Header cap drives paging**: `scode-ipc/v1` caps a frame header at 64 KiB, so text geometry (480 chars),
  search (100 matches), outline (200 entries) and export (48 KiB chunks) are paged with `next` cursors; a
  reply always carries JSON only in the header and pixels only in the payload.
- **Encrypted documents**: reader-core answers `ErrorKind::Encrypted` from `open_file`; the service turns that
  into `ok { encrypted: true }` (no document kept) so the host can ask for a password and call `open` again.
- **Sandbox and `/proc`**: under Landlock the service cannot read `/proc/self/task`, so `status.threads` is
  `null` there; the tests read `/proc/<pid>/task` from the host side instead.
- **Tile plan**: tiles are anchored on the 512 px grid of the page's device pixels and clipped to the viewport
  and the page, so a viewport at any offset gets exactly its pixels (0 % overscan) and never a tile outside
  the page; the host decides whole-page vs tiles with `whole_page_fits` (≤ 2 000 000 px).

## Adaptation list

See `services/scode-pdf/VENDOR.md` for the complete table (reader-core: `Cargo.toml` features/deps,
4 files deleted, 12 changed, 7 test files changed/deleted; reader-export: `Cargo.toml`, `lib.rs`, `model.rs`,
`page.rs`, 6 files deleted). Notable: `hash_file_in_background` (one thread per document at
`document.rs:812`) is gone with the OCR cache — **open spawns 0 threads** (measured below: 2 threads
= main + worker, idle). `PageRenderer` (`tiles.rs`) still compiles for reader-core's tests; **scode-pdf
never constructs it — zero bitmap/tile cache in the service**.

## Commands and counts

| Command (cwd) | Result |
|---|---|
| `cargo test --workspace --no-fail-fast` (`services/scode-pdf`) | **121 passed / 0 failed / 1 ignored**: `reader-core tests/it` 99, `scode-pdf` lib 5, `fault` 5, `lifecycle` 5 (+1 ignored), `render` 3, `seeds` 1, `text_search_export` 3 |
| `cargo test --test lifecycle -- --ignored` | 1 passed (60 s idle check, 60.2 s) |
| `cargo clippy --workspace --no-deps --exclude reader-core --exclude reader-export --all-targets -- -D warnings` | clean. `cargo clippy -p reader-core -p reader-export --all-targets`: **1 warning**, upstream's (`hayro/raster.rs:1479 needless_range_loop`), left as is (vendored code, minimal-change rule). Without `--no-deps` clippy lints the path dependencies too and fails on that one line, hence the two flags; the vendored `vendor/*` crates are not linted. |
| `rustfmt --edition 2024 --check src/lib.rs src/main.rs tests/*.rs benches/pdf_bench.rs fuzz/fuzz_targets/pdf_open_render.rs` | clean (`cargo fmt` would follow `pub mod` into nothing vendored, but `rustfmt` on our files is the explicit form; `reader-core`, `reader-export`, `vendor` were not reformatted) |
| `cargo bench --bench pdf_bench` | see §Bench |
| `cargo test -p scode-service --no-fail-fast` (root workspace) | **43 passed / 0 failed / 1 ignored** in the final run (lib 12, `child_concurrent` 5, `child_loop` 3, `fault_suite` 14 + 1 ignored, `ipc_props` 8, `sandbox_linux` 1). `fault_suite::f4` is a **pre-existing flake** (§Residuals). |
| `cargo clippy -p scode-service --all-targets -- -D warnings`, `cargo fmt --all -- --check`, `cargo check --workspace` | clean / clean / ok (root) |
| `cd services/scode-pdf/fuzz && cargo +nightly fuzz run pdf_open_render ../tests/fixtures/fuzz -- -rss_limit_mb=2048 -timeout=15` | not run (cargo-fuzz is not installed on the box: `cargo fuzz --version` → "no such command"); `tests/seeds.rs` is the gate |

## Measured

### Seeds — all 14 through the real service (`Supervisor` spawns `scode-pdf --sandbox`, seed on fd 0, 10 s deadline)

`open` then `render { page: 0, scale: 1.0 }`; every seed answered, no timeout, no crash, no quarantine
(`supervisor.quarantined()` empty), process gone after `close`. Times are open + render on the debug build.

| Seed | `open` | `render` page 1 @ 1.0 | ms |
|---|---|---|---|
| `fuzz-01-jpx-oom.pdf` | ok, 1 page | ok 88×128, 45,056 B inline, `truncated: false` | 2 |
| `fuzz-02-ccitt-oom.bin` | `E_PARSE` "not a PDF the engine can read" | — (no document) | 2 |
| `fuzz-03-ccitt-hang.bin` | `E_PARSE` (not a PDF: a bare CCITT stream, not a container) | — | 2 |
| `fuzz-04-render-hang.pdf` | ok, 1 page | ok 88×128, `truncated: false` | 20 |
| `fuzz-05-glyph-cache-overflow.pdf` | ok, 4 pages | ok 612×792, 1,938,816 B | 7 |
| `fuzz-06-ops-parse-oob.pdf` | ok, 1 page | ok 612×792 | 7 |
| `fuzz-07-hayro-font-diff-overflow.pdf` | ok, 1 page | ok 612×792 | 7 |
| `fuzz-08-predictor-mul-overflow.bin` | `E_PARSE` (bare stream) | — | 2 |
| `fuzz-09-predictor-div-zero.bin` | `E_PARSE` (bare stream) | — | 2 |
| `fuzz-10-ccitt-rows-past-the-limit.bin` | `E_PARSE` (bare stream) | — | 2 |
| `fuzz-11-jbig2-empty-height-classes.pdf` | ok, 1 page | ok 512×727, 1,488,896 B | 20 |
| `fuzz-12-jbig2-refinement-past-the-page.bin` | `E_PARSE` (bare stream) | — | 3 |
| `fuzz-13-cid-widths-over-45-million-cids.pdf` | ok, 1 page | ok 612×792 | 11 |
| `fuzz-14-jbig2-pattern-128-wide.bin` | `E_PARSE` (bare stream) | — | 3 |

The seven `.bin` seeds are stream fragments (reader-core's `limits.rs` feeds them to the decoders through a
synthetic page); handed to `open` as a document they are refused as non-PDF in ≤ 3 ms — a structured
`E_PARSE`, which is the contract. The decoders' own caps are still exercised by `cargo test -p reader-core`
(`limits.rs::hostile_files_fail_cleanly` reads the same 14 files from `tests/fixtures/fuzz`).

### Fault suite (`tests/fault.rs`, sandboxed service)

| Case | Observed |
|---|---|
| empty, truncated (`%PDF-1.4` + two objects, cut), zip-ish bytes, binary garbage on fd 0 | `E_PARSE` each, < 2 s, service `Active`, gone after close |
| a directory fd on fd 0 | `E_IO`/`E_PARSE` (reader-core's `Io` from `read_to_end`/`metadata`), service `Active` |
| page out of range (3 and 99 999 on a 3-page doc), scale 0 / −1 / `"NaN"` / 65 / missing, `page: "one"`, tile outside the page, tile 0 wide, tile 513 px | `E_PARSE`, empty payload, **before any render**; 10 param errors + 9 op errors (`text` page range, `find` empty / max 10 001 / bad regex, `export` "docx" / page 7, `select` rect of 2 numbers, unknown op, `list` → `E_UNSUPPORTED`); the service answered `status` afterwards (`pageCount: 3`) |
| tile `{x: 580, y: 770, w: 128, h: 128}` at 1.0 on Letter | clamped to 32×22 (`tile.x/y` echoed, payload 32·22·4 B) |
| **1 000 003-object page tree** (1 M chained `/Pages` nodes, 100 MiB on disk, `PageTreeBomb`) | `open` + `render` in **2 515 ms**, `pageCount: 1`; `status`: `liveBytes 142 MB`, `peakBytes 221 MB` ("highest 211 MB (open 211)") — bounded by reader-core's caps, under the 512 MiB cap; service `Active`, gone after close |

### Render contract (`tests/render.rs`)

| Check | Observed |
|---|---|
| whole Letter page @ 1.0 | 612×792, payload 612·792·4 = 1,938,816 B, every alpha byte 255, 200+ ink pixels, `tile: null`, `truncated: false`, `provisional: false` |
| `whole_page_fits` | Letter @ 1.0 and @ 2.0 (1,938,816 px) true; @ 3.0 (1836×2376 = 4,360,416 px) false |
| `plan_tiles(Letter, 3.0, 1024×768 at 0,0)` | exactly 4 tiles: (0,0,512,512), (512,0,512,512), (0,512,512,256), (512,512,512,256) |
| tile pixels vs whole page @ 3.0 | each tile's bytes equal the whole-page bitmap's at the same device pixels on > 99.5 % of pixels (antialiasing at strip edges accounts for the rest) |
| `shm: true` | `pixels: { shm: { slot: 1, len: 240000 } }`, payload empty, 1 fd, its bytes == the inline bytes of the same tile, slot 2 on the next call |

### Text, search, export (`tests/text_search_export.rs`, generated PDFs: Letter, heading 20 pt Helvetica-Bold a seventh of the way down, N paragraphs 11 pt)

| Check | Observed |
|---|---|
| `text` page 0 | chars in order `1 Alpha…`, `quad` of the first glyph `[72.0, 84.4, 83.1, 84.4, 83.1, 106.4, 72.0, 106.4]` (x 72 = the left margin; y 84–106 ≈ baseline 690 from the top), body size < heading size, body below the heading, `next` set; `layout` → ≥ 20 words, ≥ 12 lines |
| `select` | rect over the heading → `"1 Alpha"`; rect over paragraph 1 → starts with `"Page 1 paragraph 1"`; empty rect → `""`, `range: null` |
| `find "paragraph 3"` on 300 pages | `total 300`, `truncated false`, 100 matches per reply, 3 replies through `next`, matches in page order, previews contain the query; `max: 150` → `total 150`, `found 300`, `truncated true`; case-sensitive `"PARAGRAPH 3"` → 0, insensitive → 300; regex `"paragraph 1[0-2]"` → 900; `cursor` without a session → `E_PARSE` |
| `status` after the 300-page search | `"allocated now 4 MB (text 3, other 1); highest 4 MB"` |
| `export` 300 pages, Markdown | 241,371 bytes in **5 replies** (48 KiB chunks, `next` cursors), first reply 1,192 ms (debug build), `blocks.headings ≥ 300`, `# 1 Alpha` heading lines, the last page present, `failedPages: []`; `pages: [1, 2]`, `"text"` → only those two pages' text |
| `outline {}` on the untagged generated PDF | `items: []` |

### Lifecycle (`tests/lifecycle.rs`, serialized within the file; service spawned sandboxed)

**(a) 20 open → render (page 0 @ 1.0 + a 512 tile @ 3.0) → text → `close` cycles.** Service Pss
(`/proc/<pid>/smaps_rollup`) right before `close {}`, host Pss after the reap, one warm-up cycle discarded:

| Cycle | 0 (warm-up) | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 |
|---|---|---|---|---|---|---|---|---|---|---|---|
| service KiB | 16,432 | 16,742 | 16,456 | 16,677 | 16,429 | 16,444 | 16,674 | 16,430 | 16,425 | 16,615 | 16,391 |
| host KiB | 10,144 | 12,472 | 12,496 | 12,508 | 12,516 | 12,520 | 12,536 | 12,536 | 12,552 | 12,552 | 12,560 |

| Cycle | 11 | 12 | 13 | 14 | 15 | 16 | 17 | 18 | 19 | 20 |
|---|---|---|---|---|---|---|---|---|---|---|
| service KiB | 16,242 | 16,438 | 16,454 | 16,434 | 16,262 | 16,737 | 16,438 | 16,419 | 16,434 | 16,257 |
| host KiB | 12,568 | 12,568 | 12,568 | 12,572 | 12,580 | 12,580 | 12,580 | 12,584 | 12,592 | 12,596 |

Least-squares slope over cycles 1–20: **service −10.8 KiB/cycle, host +5.6 KiB/cycle** (budget ≤ 64 KiB/cycle).
An earlier run with the file's tests in parallel gave service +175 KiB/cycle — an artefact: Pss splits a
shared mapping between the processes that map it, so other live `scode-pdf` processes changed each one's
share; the file now serializes its tests. Exit after `close()` + socket shutdown in every cycle: < 250 ms
(typically 1 ms), no `killpg` needed.

**(b) Idle-open** (50-page document; after one render, one find, one text): `status` → `threads: null`
(sandbox), host-side `/proc/<pid>/task` = **2** (main + worker: reader-core opened with 0 threads);
`utime+stime` **29 → 29 ticks**, voluntary context switches **10 → 10**, nonvoluntary **0 → 0** over 5 s;
Pss 18,725 → 18,725 KiB.

**(c) EOF exit**: `close {}` then socket shutdown → child gone in **1 ms**, supervisor threads 0 and
reaper gone (`stats().threads_alive == 0`). `ignore-eof` is covered by the host's `fault_suite::f5`.

**(d) Cancel**: a dense page (40 000 translucent circles) rendered at scale 5; `cancel { gen: 0 }` sent
100 ms in: cancel replied in **0 ms**; the render replied `E_CANCELLED` **1 ms** after the cancel (102 ms
after it started; budget 300 ms); a `status` at the cancelled generation is refused (`E_CANCELLED
"cancelled before start"`), and after `bump_gen()` the next render at the new generation succeeds.

**(e) `-- --ignored` 60 s idle-open** (300-page document after one render): ticks 1 → 1, voluntary
switches 11 → 11, nonvoluntary 0 → 0, threads 2 (60.2 s).

**PSS in use** — 300-page document (938 KiB on disk), sandboxed service: `open` 10 ms (debug build); Pss
**12,058 KiB after open**, **17,070 KiB after three renders** (page 0 @ 1.0, page 1 @ 2.0, one 512 tile
@ 3.0), 2 threads; `memtag`: "allocated now 2 MB (open 1, record 1, other 1); highest 10 MB (pixels 7,
render 1, open 1, other 1)". Against the survey's 70–120 MiB in-use estimate: **measured 12–17 MiB** for
this (text-only, no images) document — the estimate assumed lists, glyph and index caches filling their
budgets, which a 938 KiB text document does not. A heavy page would sit higher; not measured here.

### Bench (`cargo bench --bench pdf_bench`, release `lto = "thin"`, 40-run survey then divan 100 samples)

Each divan sample opens its own 300-page document (so "cold"); the survey runs each op on an already-open
document after one warm-up ("warm"). The service path is used throughout (`scode_pdf::{open, render,
text, search}` under a `Guard`, `memtag::Counting` installed).

| Bench | survey p50 | survey p95 | divan median (cold, incl. a 3.7 ms open) |
|---|---|---|---|
| `open_300_pages` | 3,541 µs | 5,217 µs | 3.74 ms (fastest 3.26, slowest 8.71) |
| `render_letter_1x` (page 1, 612×792) | 1,588 µs | 3,413 µs | 5.99 ms |
| `render_tile_512_3x` (512×512 tile) | 673 µs | 764 µs | 6.26 ms |
| `text_page` (page 2, geometry JSON) | 853 µs | 1,041 µs | 6.74 ms |
| `find_300_pages` ("paragraph 3", 2 threads, cold index) | 72,670 µs (warm index) | 78,071 µs | **305.7 ms** (cold: 300 pages interpreted) |

`memtag` after the survey: open 2 MB live / 7 MB peak; find 7 MB live / 8 MB peak.

## Deviations from the brief (deliberate)

1. **Search is paged, not streamed** (`research/notes/…` §7.2 says "streaming compact hits"): the wire's
   contract is one reply per request and the header is capped at 64 KiB, so `find` returns 100 matches
   per reply with a `next` cursor served from the kept session (≤ 10 000 offsets = 80 KB); `find_on_page`
   was not needed for the cursor pages since all kept offsets are already in memory.
2. **Memory cap through a per-op watchdog thread**, not "inside the `CancelToken` polling path": reader-core's
   `CancelToken` wraps a private `Arc<AtomicBool>`, so the only hook is to set it; the watchdog (joined
   before the reply, so the idle process stays at 2 threads) does that within 25 ms of the cap being crossed.
3. `status.threads` is `null` under the sandbox (Landlock denies `/proc`); the tests read it host-side.
4. The whole-page-vs-tile decision (`plan_tiles`, `whole_page_fits`) is a pure library function the host
   uses; the service renders whatever it is asked for, as specified ("the host asks for 512×512 tiles").
5. `vello_shaders` is vendored for provenance but has no `[patch.crates-io]` entry (it would be "not used
   in the crate graph" and Cargo warns).
6. rustix gained the `event` and `pipe` features in `crates/scode-service/Cargo.toml` (two lines) for the
   safe `poll`/`pipe` the concurrent loop needs; the brief allowed editing `child.rs` + its tests, this is
   the one manifest change that edit required.
7. `services/scode-pdf/src/pdfgen.rs` (the PDF writer the brief asked for "in the test") lives in the lib so
   the bench and the fuzz target share it.

## Residuals / assumptions

- **`fault_suite::f4` (host crate) is flaky before and after this change**: 5 isolated runs failed 2/5 on
  `master`'s `child.rs` (verified by temporarily restoring the three files) and 2/5 with the new one. Cause:
  two waiter threads race to send, and the mock crashes on whichever frame arrives first, so the logged id
  is `2` instead of `1`. Not fixed here (out of the allowed files' intent; the fix is to accept either
  single id or serialize the two sends in the test).
- `cargo fuzz` is not installed; `fuzz/pdf_open_render` compiles only under `cargo +nightly fuzz` and was
  not built here. The 14 seeds run through the real service in `tests/seeds.rs` (the gate).
- Text pages' `quad` is the glyph's font box (ascender to descender), not the ink box.
- `find` keeps a session (≤ 10 000 offsets + the query string) until the next search or `close`; an export
  session holds the whole Markdown (241 KB for 300 pages; a 20 000-page cap applies to `pages`).
- The bench's `render` rows include a fresh `open` per divan sample; the survey columns are the per-op
  numbers to quote.
- Assumed, not measured: behaviour under a cgroup with `memory.max` (unsupported on this box); Windows and
  macOS (Linux-only sandbox and `/proc` readers); a 512 MiB-cap hit in a real document (the 1 M-node bomb
  peaked at 221 MB; the cap path is unit-exercised only through `check_before`/`Watchdog` compilation).
- The first debug build of the workspace took 2 m 23 s for the dependencies and ≈ 1 min for `reader-core`
  (opt-level 1 for vendored crates); the release build for the bench was not timed precisely (it completed within the ~10 min window between launching it and reading the log), with `CARGO_BUILD_JOBS=2`.
