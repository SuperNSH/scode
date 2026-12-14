> **Post-synthesis correction (2026-12-14):** tree-sitter 0.28 does not exist (use 0.27.3); `fff-search` has no `gitoxide` feature; `async-lsp` has no `tokio` feature. See `research/dependency-pin-check.md`.

# Track S2 — Rust ecosystem synthesis

| | |
|---|---|
| Status | Synthesis complete — decision record for the next PRD/ADR edit pass (not a spec) |
| Owner | pi orchestrator (Track S2) |
| Last updated | 2026-12-14 |
| Depends on | `research/briefs/S2-rust-synthesis.md`, `research/{nsh-ecosystem,rust-core,rust-runtime,rust-search}-audit.md`, `docs/prd/{030,040,050,060,070,090,100,110}*.md`, `docs/adr/*`, `docs/project-structure.md` |

Note on inputs: `docs/adr/0011-rust-core-crates.md` and `docs/adr/0012-ecosystem-dependencies.md` listed in the brief **do not exist yet** (`ENOENT` on `docs/adr/`, which stops at `0010-file-index.md`). §4 tracks both as missing deliverables alongside the exact edits needed in existing docs.

---

## 1. Verdict

**Land now (no spike needed):** lock `scode-doc` on `ropey = "=1.6.1"` + `imara-diff = "=0.2.0"` (`research/rust-core-audit.md:13-16`), `scode-syntax` on static `tree-sitter = "=0.28.0"` + `tree-sitter-highlight = "=0.28.0"` with an ABI `13..=15` CI check (`:119-125`), `scode-search` on `grep-searcher = "=0.1.18"` + `grep-regex = "=0.1.15"` + `regex = "=1.13.2"` + `memchr = "=2.8.4"` + `ignore = "=0.4.35"` directly (`research/rust-search-audit.md:18,79-91,234-240`), `rust-i18n = "=4.2.4"` behind a scode reactive locale signal (`research/nsh-ecosystem-audit.md:260-275`), and exact `nsh = "=0.9.0"` + matching CLI (`:184-194`); reject `extism`, `salsa`, `tower-lsp-server`, RA `lsp-server`, `rowan`, `xi-rope`, `similar` (prod), `crop` (v1), `fancy-regex`/`grep-pcre2`, `nsh-skia`, `nsh-webgpu`, `widgets`, and `gpui-kit` as a second UI layer, and borrow methodology only from `nsh-perf-bench` (unlicensed). **Gate behind M1/M4 spikes before locking in:** `async-lsp = "=0.2.4"` (must pass G1/G2/G3 framing-cap, queue-bound, and leak gates; `research/rust-runtime-audit.md:97-115`), `fff-search = "=0.12.0"` (`gitoxide` implicit-feature resolution, SIGSEGV/panic-hook self-test, 200k-file RSS; `docs/adr/0010-file-index.md:17-34`), `ropey` line-break parity with `nsh-base` Editor (`research/rust-core-audit.md:45-52`), real-font 200k-line Editor S4 benches (`research/nsh-ecosystem-audit.md:92-95`), `nsh-longbridge` Editor-theme coexistence (`:236-240`), a 1-day `gpui-fast` Wayland spike after unifying 0.1.22 vs 0.1.23 (`:209-214`), `nucleo-matcher` MPL-2.0 legal review for M2+, and `wasmtime = "=50.0.4"` S8 cold-start + WIT bindgen verification in M4 (`research/rust-runtime-audit.md:286-298`).

---

## 2. Conflicts resolved

1. **`nucleo-matcher` (MPL-2.0): core audit recommends for palette (`research/rust-core-audit.md:19-20,162-167`) vs search audit says avoid (`research/rust-search-audit.md:155-158,255`).**
   - *Evidence:* `docs/prd/110-security.md:76` already puts `MPL-2.0 reviewed` on the `cargo-deny` allowlist; MPL-2.0 is file-level weak copyleft (unmodified crates.io usage does not copyleft scode crates). Track L rejected `nucleo` for the *file-index fallback* (avoiding a second file matcher); Track J scoped `nucleo-matcher` strictly to non-file lists (command palette, symbols) and noted its own docs warn against calling `nucleo-matcher` synchronously above ~100 items (`references/nucleo/matcher/src/lib.rs:8-12`, cited in `rust-search-audit.md:149-151`).
   - *Ruling:* **Defer `nucleo-matcher` out of M1.** Ship M1's ~100-command palette with a ~50-line MIT subsequence scorer over `memchr` in `scode-search` (zero extra dep, zero legal gate). Adopt `nucleo-matcher = "=0.3.1"` in M2 (with `cargo-vet` + license sign-off) only when symbol lists/palette exceed ~500 items or need Unicode casefold/grapheme highlights; isolate it in `scode-search`, never edit MPL sources in-tree, and defer the `nucleo =0.5.0` worker until a streaming >1k-item picker exists.

2. **`fff-search` grep (`docs/adr/0010-file-index.md:14-19`, `docs/prd/090-workspace-io.md:87-88`) vs `grep-searcher` + `grep-regex` (`research/rust-search-audit.md:18,79-91`).**
   - *Evidence:* `fff-grep` is slice-only ("no file/reader/mmap search", `references/fff/crates/fff-grep/src/lib.rs:5` via `rust-search-audit.md:81`), forcing whole-file `&[u8]` reads and coupling text search to `fff-search`'s LMDB/watcher lifecycle. Meanwhile `docs/prd/090-workspace-io.md:61-62` already turns off fff's mmap/content cache (`enable_content_indexing=false`), removing its warm bigram advantage. `grep-searcher 0.1.18` streams via a 64 KiB rolling buffer (`line_buffer.rs:6`), cancels per match via `Sink::matched() -> Ok(false)` (`sink.rs:124-130`), handles binary/BOM/max-matches natively, and defaults to `MmapChoice::never()` (avoiding SIGBUS on concurrently saved files, `rust-search-audit.md:63-70`).
   - *Ruling:* **Track L wins.** Use `grep-searcher` + `grep-regex` + `ignore` directly in `scode-search` for workspace text search (`MmapChoice::never()` by default). Narrow `scode-index` (`fff-search`) to **path indexing + quick open + watcher only**; drop `search_text` from `FileIndex` (revisit a bigram candidate filter over the index only if warm 100k-file benchmarks miss the 1.5 s first-results budget).

3. **`async-lsp` unbounded channel (`G1`), unchecked `Content-Length` allocation (`G2`), and missing outgoing timeout/cancel (`G3`) (`research/rust-runtime-audit.md:97-115`).**
   - *Evidence:* `async-lsp 0.2.4` allocates `vec![0u8; content_len]` unchecked (`references/async-lsp/src/lib.rs:436-446`), uses `mpsc::unbounded()` (`:502-513`), leaks `outgoing` map entries when request futures drop (`:603-608,768-785`), and `Concurrency` cancels incoming requests only (`concurrency.rs:150-164`). Both `tower-lsp-server` and RA `lsp-server` have the same uncapped frame read (`rust-runtime-audit.md:113-116`).
   - *Ruling:* **Adopt `async-lsp = "=0.2.4"` behind a `scode-lsp::transport` seam + mandatory M1 spike gates.** Close G1 in the supervisor (bounded `tokio::sync::mpsc(512)` + newest-wins `OpQueue` before `ServerSocket::notify`); close G2 **without forking** by wrapping child stdout in a ~60-line `CappedLspReader<R: AsyncBufRead>` that validates `Content-Length <= 64 MiB` before `async-lsp` parses the header (above cap ⇒ `io::Error` ⇒ kill server); close G3 in the supervisor (`timeout` + send `$/cancelRequest` + drop stale `(id, rev)`). **Fallback trigger:** if the 10k-unanswered-request test leaks `outgoing` entries unacceptably or G2 wrapper proves brittle, swap `async-lsp` for a ~300-line in-house `MainLoop` + RA-shaped `ReqQueue`.

4. **`wasmtime` pin `=50.0.4` vs audited `53.0.0-dev` vs `extism` (`research/rust-runtime-audit.md:30,192-212,286-298`).**
   - *Evidence:* `references/wasmtime` is unreleased `53.0.0-dev` (`Cargo.toml:228`); `references/extism/runtime/Cargo.toml:12-24` proves `wasmtime = "=50.0.4"` + `wasmtime-wasi = "=50.0.4"` resolve cleanly with minimal features. `extism` is core-module PDK only (no Component Model/WIT), enables HTTP/filesystem registration by default, and uses a process-global timer + `atexit` (`rust-runtime-audit.md:201-208,314-317`).
   - *Ruling:* **Use `wasmtime` directly, postponed to M4** (zero M1–M3 compile/binary tax). Pin `=50.0.4` (or the latest audited stable release when M4 opens), re-verify every `Component`/`ResourceLimiter`/epoch call against that pin in S8, and copy only extism's patterns (`precompile_component` at install, dedicated epoch timer thread, per-call fuel + memory cap). Revisit `extism` only if M4's WIT bindgen spike fails its ergonomics/cold-start gate.

5. **`nsh-perf-bench` has no license (`research/nsh-ecosystem-audit.md:142-146,287`; `research/rust-search-audit.md:221`).**
   - *Evidence:* Both audits verified no `LICENSE` file and no `license` field in any `Cargo.toml` (`README.md:236`, `docs/PUBLISHING.md:15`). All rights are reserved.
   - *Ruling:* **Methodology only — zero code, script, or patch copying.** Clean-room implement in `scode-bench` / `benchmarks/`: warmup/cooldown phase schedules, `metadata.json` (HEAD, dirty flag, binary/lock SHA-256), `env.txt`, ≥30-run p50/p95/p99 + median-of-runs tables; request opt-in diag hooks upstream instead of vendoring `patches/nsh-002`; never cite its finance runs as scode baselines.

---

## 3. Dependency matrix

| Crate | Version pin | License | Role | Verdict | Owner | First benchmark / test |
|---|---|---|---|---|---|---|
| `ropey` | `=1.6.1` (`simd`, `cr_lines` — verify vs NSH) | MIT | Shadow mirror, line index, UTF-16 | **depend** | `scode-doc` | Mirror refresh + UTF-16 proptest vs NSH `offsetToPosition` (M1) |
| `imara-diff` | `=0.2.0` (default) | Apache-2.0 | Interim line+hunk diff (≤256 KB) | **depend** | `scode-doc` | Divan diff @256 KB/1 MB; edit-script parity vs `similar` oracle (M1) |
| `tree-sitter` | `=0.28.0` (`std` only) | MIT | Incremental parser core (ABI 13..=15) | **depend** | `scode-syntax` | ABI `13..=15` CI assert; 1k-line 1-char reparse ≤8 ms p95 (M1) |
| `tree-sitter-highlight` | `=0.28.0` | MIT | Highlight query runner behind `Syntax` trait | **depend** | `scode-syntax` | Golden token classes + 100-edit incremental==full test (M1) |
| `grep-searcher` | `=0.1.18` | Unlicense OR MIT | Streaming workspace text search (`MmapChoice::never`) | **depend** | `scode-search` | Dual-corpus vs `rg` + Esc-cancel latency + 100k first-result ≤1.5 s (M1/M2) |
| `grep-regex` | `=0.1.15` | Unlicense OR MIT | Linear-time workspace regex (`size_limit 10 MiB`, `dfa 4 MiB`) | **depend** | `scode-search` | Pattern >4 KiB rejection + CRLF/word/Unicode match tests (M1/M2) |
| `regex` | `=1.13.2` (default) | MIT OR Apache-2.0 | In-file `&str` regex/captures (non-Editor paths) | **depend** | `scode-search` | Pathological pattern O(mn) guard + capture bench (M2) |
| `memchr` | `=2.8.4` (no `logging`) | Unlicense OR MIT | Literal prefilter & M1 palette scorer | **depend** | `scode-search` | Divan literal scan + iai-callgrind kernel (M1) |
| `ignore` | `=0.4.35` | Unlicense OR MIT | Parallel walker, `.scodeignore`, `IgnoreIndex` fallback | **depend** | `scode-index`, `scode-search` | 8-case ignore precedence + symlink-loop test suite (`rust-search-audit.md:191-208`) (M1) |
| `nucleo-matcher` | `=0.3.1` (M2 gated) | **MPL-2.0** | Non-file fuzzy (palette/symbols >500 items) | **defer → depend M2** (post legal review) | `scode-search` | Ranking + highlight-index latency on 5k-symbol fixture (M2) |
| `async-lsp` | `=0.2.4` (`omni-trait,tokio,tracing`) | MIT OR Apache-2.0 | LSP client `MainLoop`/`Router` behind `Transport` seam | **depend (gated)** | `scode-lsp` | G1 stalled-read cap, G2 2 GB `Content-Length` reject, G3 10k-leak test (M1) |
| `lsp-types` | `=0.95.1` (match `async-lsp` lock) | MIT | Single workspace LSP protocol types (ban `gen-lsp-types`) | **depend** | `scode-lsp` | Diff 0.94→0.95.1 `Uri`/sync types + mock-server golden trace (M1) |
| `tokio` | `1` (`rt-multi-thread,process,io-util,sync,time,macros`) | MIT | 2-worker LSP async runtime (never in leaf cores) | **depend** | `scode-lsp` | Tokio→engine bounded-channel drain & stale-drop test (M1) |
| `wasmtime` | `=50.0.4` (minimal features; re-verify at M4) | Apache-2.0 WITH LLVM-exception | E1 component-model host in `scode-ext-host` | **depend (M4)** | `scode-ext` | S8: binary size, cold/cached start, fuel/epoch/64 MiB stop tests (M4) |
| `wasmtime-wasi` | `=50.0.4` (`p2`, empty ctx) | Apache-2.0 WITH LLVM-exception | Sandboxed WASI p2 (no preopens, no env/net) | **depend (M4)** | `scode-ext` | Capability refusal suite (`ERR_ACCESS_DENIED`, zero ambient FS/net) (M4) |
| `rust-i18n` | `=4.2.4` (`"4"`) | MIT | Compile-time Rust UI strings (`_version: 1`, shared `locales/`) | **depend** | `scode-proto` / `scode-native` | Reactive locale-store switch + `dhat` zero-leak check (M1/M2) |
| `fff-search` | `=0.12.0` (`ripgrep,gitoxide`; no `zlob`/`libgit2`) | MIT | Path index, quick open, watcher (NOT text grep) | **depend (gated)** | `scode-index` | `gitoxide` build check, runtime SIGSEGV/panic-hook self-test, 100k/200k RSS bench (M1) |
| `gpui-fast` | `0.1.22` (indirect via `nsh-platform-gpui`; unify vs `0.1.23`) | Apache-2.0 | Optional NSH GPUI backend spike only | **reference / indirect spike** | platform owner | 1-day M1 Linux Wayland+Vulkan S1 checklist (M1) |

*(Additional ecosystem verdicts from Track I: `nsh-core`/`nsh-base` `=0.9.0` Apache-2.0 **depend**; `nsh-longbridge` Apache-2.0 **reference now, pinned-commit candidate M2**; `nsh-compat` Apache-2.0-no-file **reference**; `nsh-perf-bench` unlicensed **methodology only**; `gpui-kit`/`nsh-skia`/`starter` **reference**; `nsh-webgpu`/`widgets`/`extism`/`salsa`/`tower-lsp-server`/`lsp-server`/`rowan`/`xi-rope`/`tree-house` **avoid in v1**.)*

---

## 4. Doc changes (already applied vs still missing/wrong)

### 4.1 Already applied in current docs (verified)
- `docs/adr/0002-editor-delta-contract.md:13-30`, `docs/prd/040-editor-substrate.md:44,71-75,145-147`, `docs/prd/100-performance.md:191-193`: echoing controlled default, 64-unechoed-copy memory blocker, upstream U1(a)/(b) first, 256 KB diff cap.
- `docs/adr/0010-file-index.md:17-34`, `docs/prd/090-workspace-io.md:58-82`: `fff-search = "=0.12.0"` (`ripgrep,gitoxide`), mmap/content cache off, `init_tracing`/`install_panic_hook` banned + runtime self-test, LMDB clarified as ≤24 MiB frecency/queries only.
- `docs/prd/030-architecture.md:71-74,113-114,211-215,237,249`: tokio→engine handoff (N3), removed `SYN --> DOC`, added `scode-languages`, fixed `.vscode` < `.scode` settings precedence, fixed SQLite vs LMDB prose, pinned MSRV `1.97`.
- `docs/prd/050-syntax-intel.md:96-108`, `docs/prd/060-lsp.md:121-130`: `EditorTextEdit`/`EditorText::rope()`, 8 theme tokens, native LSP snippets P0, `presentDefinitionLink` hover-only.
- `docs/prd/100-performance.md:20-21,72-80,90-91,128`: expected p50 caveat, proposed S8 tags, MB/MiB rule, `#3-definitions` anchor, §10 trace vocabulary.

### 4.2 Still missing or wrong (exact `path:line` + replacement)

1. **`docs/adr/0011-rust-core-crates.md` & `docs/adr/0012-ecosystem-dependencies.md` (missing)** + **`docs/README.md:223-224,267`**: neither ADR exists; README stops at ADR-0010 and omits Track I/J/K/L audits.
   - *Replace/add:* create `0011-rust-core-crates.md` (from `rust-core-audit.md` §7.1 + `rust-search-audit.md` §7 + `rust-runtime-audit.md` §7, incorporating §2 rulings above: `nucleo-matcher` M2-gated, `grep-searcher` for search, `async-lsp` G1–G3 gated, direct `wasmtime` M4, no `salsa`) and `0012-ecosystem-dependencies.md` (from `nsh-ecosystem-audit.md` §8–§9 item 8). Append both to `docs/README.md:223` and link all four new audits + `rust-synthesis.md` at `docs/README.md:267`.

2. **`docs/prd/090-workspace-io.md:87-92`**, **`docs/adr/0010-file-index.md:14-19`**, **`docs/project-structure.md:25,68-69`**, **`docs/prd/030-architecture.md:115`**, **`docs/README.md:223`**: still route workspace text search through `fff-search`'s grep engine (`search_text` on `FileIndex`).
   - *Replace `docs/prd/090-workspace-io.md:87-92` with:*
     > - Engine: `grep-searcher =0.1.18` + `grep-regex =0.1.15` in-process (`scode-search`), parallel walk via `ignore =0.4.35` (no `fff-grep`, no child process). `MmapChoice::never()` by default; regex limits: pattern ≤4096 B, `size_limit(10 MiB)`, `dfa_size_limit(4 MiB)`, `nest_limit(250)`. Bigram candidate prefilter over `scode-index` only if 100k-file benchmarks fail.
     > - Streaming: `Sink::matched` checks cancel token per match and walk visitor per file; UI batches at 30 Hz; first results ≤1.5 s on 100k files; cap 10k (`truncated=true`).
   - *Update `docs/adr/0010-file-index.md:14-19`*, `docs/project-structure.md:25,68-69`, `docs/README.md:223`: drop `search_text` from `FileIndex` and remove "text search on `fff`".

3. **`docs/prd/030-architecture.md:111-119`** & **`docs/project-structure.md:66-75`**: crate tables omit concrete core deps and i18n/salsa invariants.
   - *Replace rows in `030:112-119` (and mirror in `project-structure.md:67-73`):*
     - `scode-doc`: Depends on `proto, ropey (=1.6.1), imara-diff (=0.2.0)`
     - `scode-syntax`: Depends on `proto, tree-sitter (=0.28.0), tree-sitter-highlight (=0.28.0)`
     - `scode-search`: Responsibility `Workspace text search (grep-searcher/grep-regex), ast-grep structural (M2), palette fuzzy`; Depends on `doc, syntax, index, proto, grep-searcher, grep-regex, regex, memchr, ignore` (`+ nucleo-matcher` M2 gated); Forbidden `UI, rope types`
     - `scode-index`: Depends on `proto, fff-search (=0.12.0), ignore, globset`
     - `scode-lsp`: Depends on `proto, doc (read-only), async-lsp (=0.2.4), lsp-types (=0.95.1), tokio`
     - `scode-ext`: Depends on `proto, wasmtime (=50.0.4), wasmtime-wasi (=50.0.4, p2 empty ctx)`
   - *Append to `030:261` invariants:* `9. Locale is a scode-owned reactive signal; rust_i18n::set_locale is called only from the locale store (never leak strings into 'static caches). 10. No core depends on salsa until the gates in research/rust-runtime-audit.md §4.3 pass with measurements.`

4. **`docs/prd/040-editor-substrate.md:87`** (stale bug!) & **`:18-22,150-161`**:
   - `:87` still says `` `onCompletionAccept({item})` | telemetry-free local metric; apply `textEdit` if server provided `` — contradicts `060:124-130` (Editor already applies `insertText`/`range`!). *Replace with:* `` `onCompletionAccept({item})` | telemetry-free local metric; apply only `additionalTextEdits` via `edit()` if present ``.
   - `:21-22,150`: add ecosystem citation (`docs/dev/editor.md:11-42`, `bench.rs:83-84` fake 8 px/char measure caveat) and require a **real-font** variant of `bench_highlight_200k`/`bench_wrap_200k` in S4 (`040:150`).

5. **`docs/prd/050-syntax-intel.md:104`** & **`docs/adr/0007-tree-sitter-packaging.md:14-19`**:
   - *Append to `050:104` and `ADR-0007:17`:* `v1 uses tree-sitter =0.28.0 + tree-sitter-highlight =0.28.0 behind scode-syntax's internal Syntax trait; every bundled grammar must assert ABI 13..=15 in CI. tree-house (dynamic loading) is P2 only; rowan is rejected (no tree-sitter path).`

6. **`docs/prd/060-lsp.md:56`** & **`docs/adr/0004-lsp.md:14-15`**:
   - *Insert at `060:56` and replace `ADR-0004:14-15`:* ``Framework: `async-lsp =0.2.4` (`omni-trait,tokio,tracing`) + `lsp-types =0.95.1` behind `scode-lsp::transport`, with a 64 MiB `CappedLspReader` over child stdout; supervisor owns spawn (no shell), bounded 512 notify queue + `OpQueue` coalescing, outgoing timeouts/cancel, stale-drop, and backoff. `tower-lsp-server` and RA `lsp-server` rejected. Fail G1/G2/G3 spike gates ⇒ in-house `MainLoop` + `ReqQueue`.``

7. **`docs/prd/070-extensions.md:59-61`** & **`docs/adr/0005-extension-runtime.md:14-15`**:
   - *Replace `070:59-61` and amend `ADR-0005:14-15`:* ``ABI: direct `wasmtime =50.0.4` component model (`bindgen!`, WIT, sync `Store`, `wasm32-wasip2` with empty WASI p2 context, no preopens/env/net, no `wat`). `precompile_component` at install; deserialize on activation. Limits: 50M fuel/call + epoch timer thread + `StoreLimits` 64 MiB (1 instance/memory/table). `extism` rejected for v1 (core-module PDK + HTTP/FS defaults); revisit only if M4 WIT bindgen spike fails.``

8. **`docs/prd/100-performance.md:72-81,101-112`**:
   - *Append to `100:80`:* S8 measurement protocol (`rust-runtime-audit.md` §3.3: binary size by feature set, cold/deserialize/instantiate/first-call split, loopback RPC p95, fuel/epoch/64 MiB stop latencies, 10-ext/5-active RSS, kill→reactivate time, ≥30 runs).
   - *Append layer 7 to `100:111`:* Search harness (Criterion `grep_bench`/`fuzzy_search_bench`, dual-corpus `rg` comparison with line-count assert, Esc-cancel latency) + note: `nsh-perf-bench` is unlicensed — borrow metadata/phase/median-of-runs methodology only, zero code copied, no finance baselines; NSH in-tree `editor/bench.rs` uses a fake 8 px/char measure and must be paired with real-font S4 runs.

9. **`docs/adr/0009-desktop-backend.md:15-16`**:
   - *Replace with:* `GPUI: 1-day M1 spike via NSH's nsh-platform-gpui (gpui-fast) only — unify gpui-fast 0.1.22 vs 0.1.23 before spiking; do not add gpui-kit as a second TSX UI layer. Revisit only if GTK 4.14 Wayland IME fails S1.`

10. **`docs/prd/110-security.md:76-82`**:
    - *Amend `:76-77` allowlist:* add `Apache-2.0 WITH LLVM-exception` (`wasmtime`) and `Unlicense` (`ripgrep` crates).
    - *Append to `:82`:* pin `nsh = "=0.9.0"` + exact CLI (`nsh-compat` has no frozen release yet); `nsh-perf-bench` has no license (methodology only, zero code); `nsh-compat` lacks a `LICENSE` file in checkout (reference only).

---

## 5. Top 10 remaining improvements (ranked)

| # | Improvement | Why | Verification test / benchmark |
|---|---|---|---|
| 1 | **Add `CappedLspReader` (64 MiB) + run `async-lsp` G1/G2/G3 spike** | Closes untrusted-server OOM (`Content-Length` unchecked) and `outgoing` map leak before `scode-lsp` is load-bearing (`rust-runtime-audit.md:99-109`). | Mock server sends `Content-Length: 2000000000` (must reject with <1 MB RSS delta), stalls reads (queue capped 512), and drops 10k requests (check RSS growth). |
| 2 | **Land/vendor `nsh-base` U1 delta + no-64-copy patch & run real-font S4** | Uncontrolled mode leaks 64 full copies (`~640 MB` at 10 MB); `editor/bench.rs:83` fakes 8 px/char font metrics (`nsh-ecosystem-audit.md:92-95`). | S4: 100 edits on 1/10 MB files (RSS flat), keystroke→paint p95 ≤16 ms @10k lines, real CoreText/Pango 200k wrap+highlight bench. |
| 3 | **Audit `fff-search =0.12.0` `gitoxide` build, signal hooks, and 200k RSS** | Confirms implicit `gitoxide` feature compiles without `libgit2` C dep and `fff` SIGSEGV handler stays uninitialized (`docs/adr/0010-file-index.md:17-25`). | `cargo tree -p scode-index` bans `libgit2-sys`; runtime `sigaction` + panic-hook self-test after `FilePicker` init; 100k/200k RSS ≤80 MB, quick-open p95 ≤50 ms. |
| 4 | **Match `scode-doc`'s `ropey` line-break feature flags to `nsh-base` Editor** | Mismatched `unicode_lines` vs `cr_lines` silently shifts LSP line/UTF-16 coordinates on `\r` / `\u{2028}` (`rust-core-audit.md:45-52`). | Proptest over LF/CRLF/CR/LS/PS + surrogate-pair strings asserting `scode-doc` matches NSH `offsetToPosition`/`positionToOffset`. |
| 5 | **Benchmark `grep-searcher` on dual corpora + 100 MB single-line cancel** | Validates 1.5 s first-result budget without fff bigram prefilter and bounds worst-case non-preemptible single-line regex (`rust-search-audit.md:92-96,271`). | Criterion `grep_bench` vs `rg` on Linux tree + 100k synthetic tree (line-count parity); Esc-cancel latency test on normal + 100 MB 1-line file. |
| 6 | **Run `cargo-deny` duplicate-major check across NSH + `scode-search` + `scode-syntax`** | Known skew risks: `regex-cursor 0.1.5` (`nsh-base`) vs `regex-automata 0.4.19` (`grep-regex`); `similar 2.7.0` (`tree-sitter`) vs `3.3.0`; `lsp-types 0.94` vs `0.95.1`. | `cargo deny check bans licenses advisories` green in CI from commit 1. |
| 7 | **Fix `onCompletionAccept` double-apply (`040:87`) & test LSP snippets** | Calling `ref.edit()` on `textEdit` duplicates text the Editor already inserted (`nsh-base` `completion.rs:26-34`). | Headless `nsh test` accepting snippet completion (`kind: Snippet` + `range` + `additionalTextEdits`), asserting single insert + Tab placeholder walk. |
| 8 | **Implement `scode-syntax` `EditorHighlighter` with `guess()` & ABI CI assert** | `edited()` may run on the engine thread (must be O(edit) record-only); `guess()` avoids uncoloured jump-to-end (`docs/prd/050-syntax-intel.md:91-100`). | CI test asserts `LANGUAGE_VERSION` in `13..=15`; golden token test (8 NSH classes); 1k-line incremental reparse ≤8 ms p95; jump-to-line-100k trace. |
| 9 | **Build reactive `rust-i18n` locale store sharing `_version: 1` `locales/`** | Avoids `starter`'s `'static` leak pattern (`nsh-ecosystem-audit.md:260-265`) and keeps Rust/TSX strings single-sourced. | Live locale switch test updates both Rust errors and TSX labels; `dhat` asserts zero growing heap allocations across 100 switches. |
| 10 | **Run M4 pre-gate S8 micro-bench on pinned `wasmtime = "=50.0.4"`** | Only unmeasured subsystem in the PRD (`rust-runtime-audit.md:214-243`); closes WIT bindgen ergonomics vs `extism` fallback before writing host code. | S8 script: host binary delta, cold/deserialize/instantiate/call p95, loop fuel+epoch stop ≤50 ms, 64 MiB OOM trap, 10-ext/5-active RSS ≤64 MB. |

---

## 6. M1 dependency plan

Exact workspace + per-crate `Cargo.toml` blocks in topological build order (MSRV `1.97`, edition `2024`, `resolver = "3"` per `docs/prd/030-architecture.md:249`).

```toml
# Cargo.toml (workspace root)
[workspace]
resolver = "3"
members = [
  "crates/scode-proto", "crates/scode-doc", "crates/scode-syntax",
  "crates/scode-languages", "crates/scode-workspace", "crates/scode-index",
  "crates/scode-search", "crates/scode-lsp", "crates/scode-bench",
  "ext/scode-native",
]

[workspace.package]
edition = "2024"
rust-version = "1.97"

[workspace.dependencies]
serde = { version = "1", features = ["derive"] }
serde_json = "1"
smallvec = "1"
thiserror = "2"
tracing = "0.1"
ropey = { version = "=1.6.1", default-features = false, features = ["simd", "cr_lines"] }
imara-diff = "=0.2.0"
tree-sitter = { version = "=0.28.0", default-features = false, features = ["std"] }
tree-sitter-highlight = "=0.28.0"
grep-searcher = "=0.1.18"
grep-regex = "=0.1.15"
regex = "=1.13.2"
memchr = { version = "=2.8.4", default-features = false, features = ["std"] }
ignore = "=0.4.35"
globset = { version = "=0.4.22", default-features = false }
fff-search = { version = "=0.12.0", default-features = false, features = ["ripgrep", "gitoxide"] }
async-lsp = { version = "=0.2.4", default-features = false, features = ["omni-trait", "tokio", "tracing"] }
lsp-types = "=0.95.1"
tokio = { version = "1", features = ["rt-multi-thread", "process", "io-util", "sync", "time", "macros"] }
rust-i18n = "=4.2.4"
nsh-core = "=0.9.0"
nsh-base = { version = "=0.9.0", default-features = false, features = ["editor", "highlight"] }
```

```toml
# 1. crates/scode-proto/Cargo.toml (leaf — no tokio, nsh, tree-sitter, serde_json in public API)
[dependencies]
serde.workspace = true
smallvec.workspace = true
thiserror.workspace = true

# 2. crates/scode-doc/Cargo.toml (leaf mirror — verify ropey features match nsh-base Editor)
[dependencies]
scode-proto = { path = "../scode-proto" }
ropey.workspace = true
imara-diff.workspace = true

# 3. crates/scode-syntax/Cargo.toml (pure Rust — NSH EditorHighlighter adapter lives in scode-native)
[dependencies]
scode-proto = { path = "../scode-proto" }
tree-sitter.workspace = true
tree-sitter-highlight.workspace = true

# 4. crates/scode-languages/Cargo.toml (M1: Rust pack only; remaining 5 P0 packs land in M2)
[dependencies]
scode-proto = { path = "../scode-proto" }
scode-syntax = { path = "../scode-syntax" }
tree-sitter-rust = { version = "<pin-ABI-13..=15>", optional = true }
[features]
default = ["pack-rust"]
pack-rust = ["dep:tree-sitter-rust"]

# 5. crates/scode-workspace/Cargo.toml (local FS, atomic save, open-file watcher, encoding, settings)
[dependencies]
scode-proto = { path = "../scode-proto" }
serde.workspace = true
serde_json.workspace = true
tracing.workspace = true
# Pin at M1 scaffold to match fff-search / cargo-deny (avoid duplicate notify majors):
notify = "<unify-with-lock>"
notify-debouncer-full = "<unify-with-lock>"
chardetng = "0.1"
encoding_rs = "0.8"
trash = "5"

# 6. crates/scode-index/Cargo.toml (path index + quick open + watcher only; IgnoreIndex fallback)
[dependencies]
scode-proto = { path = "../scode-proto" }
fff-search.workspace = true
ignore.workspace = true
globset.workspace = true

# 7. crates/scode-search/Cargo.toml (streaming text search + M1 memchr palette scorer)
[dependencies]
scode-proto = { path = "../scode-proto" }
scode-doc = { path = "../scode-doc" }
scode-syntax = { path = "../scode-syntax" }
scode-index = { path = "../scode-index" }
grep-searcher.workspace = true
grep-regex.workspace = true
regex.workspace = true
memchr.workspace = true
ignore.workspace = true

# 8. crates/scode-lsp/Cargo.toml (transport seam + supervisor + diagnostics in M1)
[dependencies]
scode-proto = { path = "../scode-proto" }
scode-doc = { path = "../scode-doc" }
async-lsp.workspace = true
lsp-types.workspace = true
tokio.workspace = true
serde.workspace = true
serde_json.workspace = true
tracing.workspace = true

# 9. ext/scode-native/Cargo.toml (ONLY crate depending on nsh-core / nsh-base)
[dependencies]
scode-proto = { path = "../../crates/scode-proto" }
scode-doc = { path = "../../crates/scode-doc" }
scode-syntax = { path = "../../crates/scode-syntax" }
scode-languages = { path = "../../crates/scode-languages" }
scode-workspace = { path = "../../crates/scode-workspace" }
scode-index = { path = "../../crates/scode-index" }
scode-search = { path = "../../crates/scode-search" }
scode-lsp = { path = "../../crates/scode-lsp" }
nsh-core.workspace = true
nsh-base.workspace = true
rust-i18n.workspace = true
tracing.workspace = true
```

**Postpone to M2:** `ast-grep-core` + `ast-grep-language` in `scode-search` (structural search is P1, not in D1); the 5 non-Rust P0 grammar crates in `scode-languages` (TS/TSX, Python, JSON, Markdown, Go); `nucleo-matcher = "=0.3.1"` in `scode-search` (only post MPL-2.0 sign-off and >500-item need); `nsh-longbridge` (pinned Git commit only after Editor-coexistence spike); `nsh-platform-gpui` / `gpui-fast` (adopt only if GTK 4.14 Wayland fails S1).

**Postpone to M4:** `crates/scode-ext/` (`wasmtime = "=50.0.4"`, `wasmtime-wasi = "=50.0.4"` with `p2`, `wit-bindgen`, MessagePack RPC crate), `scode-ext-host` child binary, and `.scx` Ed25519/zstd verification (`ed25519-dalek`, `zstd`).

**Dev-only (`crates/scode-bench`):** `divan`, `criterion`, `iai-callgrind`, `dhat`, `proptest`, and `similar` (oracle only; never in runtime crates).