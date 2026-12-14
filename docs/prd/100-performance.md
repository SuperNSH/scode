# 100 — Performance engineering and benchmarks

| | |
|---|---|
| Status | Draft |
| Depends on | [030](030-architecture.md), [040](040-editor-substrate.md) |
| Owns | Budgets, measurement definitions, harness, datasets, CI gates, optimization rules |
| Last updated | 2026-12-14 |

## 1. Principles

1. **Measure the product, not a microbenchmark.** Every budget has a user-visible path and an
   end-to-end measurement; microbenches explain regressions, they do not replace the budget.
2. **Latency before throughput.** p95/p99 keystroke and frame times are the product; batch jobs
   follow.
3. **Same hardware, same method, committed config.** Results without a method are not evidence.
4. **Gate merges on signals, releases on budgets.** Instruction counts and op counts block merges;
   wall-clock budgets block releases and run nightly on dedicated hardware.
5. **No benchmark-only paths.** A build flag that changes behavior must be named in the report.

## 2. Budget table

p50 values are **expected** until the first harness run; only p95/p99 gates are binding. Once
`benchmarks/results/` exists, p50s are replaced by measurements, not retained as aspirations.

### Startup and footprint (reference: 8-core laptop, SSD, cold OS cache for cold)

| Metric | p50 | p95 | Hard fail | Gate |
|---|---:|---:|---:|---|
| Cold start → first window | 150 ms | 250 ms | 400 ms | release |
| Cold start → interactive (typing works) | 200 ms | 300 ms | 500 ms | release |
| Warm start → interactive | 80 ms | 150 ms | 250 ms | release |
| Idle RSS (no folder) | 80 MB | 120 MB | 150 MB | release |
| RSS with 10k-file workspace, 1 file, LSP | 220 MB | 320 MB | 400 MB | release |
| Idle CPU (after 5 s) | 0.0% | 0.0% | 0.1% | merge |
| Quit | 100 ms | 200 ms | 400 ms | release |

### Editing

| Metric | Fixture | p50 | p95 | p99 | Gate |
|---|---|---:|---:|---:|---|
| Keystroke → paint | 10k lines, syntax on, 1 diagnostic | 6 ms | 16 ms | 33 ms | merge |
| Keystroke → paint | 100k lines, large mode | 10 ms | 25 ms | 50 ms | release |
| Selection drag → paint | 10k lines | 6 ms | 16 ms | 33 ms | merge |
| Scroll frame | 120 Hz | 3 ms | 8 ms | 16 ms | merge |
| Multi-caret typing | 1k cursors | 10 ms | 30 ms | 60 ms | release |
| Undo/redo | 10k-line file | 5 ms | 20 ms | 50 ms | merge |
| Find next (in file, 100k matches) | 10 MB file | 10 ms | 30 ms | 60 ms | release |
| Open 10 MB file → first screen | — | 60 ms | 150 ms | 300 ms | release |
| Open 100 MB file → first screen | read-only | 800 ms | 1.5 s | 3 s | release |
| Save 1 MB | — | 5 ms | 20 ms | 50 ms | merge |
| External reload 10 MB | clean | 50 ms | 150 ms | 300 ms | release |
| Mount 1k-row virtual list | — | 8 ms | 16 ms | 33 ms | release |
| Tab switch into 150-row list | — | 8 ms | 16 ms | 33 ms | release |

### Intelligence

| Metric | p50 | p95 | Gate |
|---|---:|---:|---|
| Incremental reparse after 1 char (1k lines) | 2 ms | 8 ms | merge |
| Highlight slice per frame | 1 ms | 2 ms | merge |
| LSP didChange → server ack (local mock) | 1 ms | 5 ms | merge |
| Completion server result → rendered | 30 ms | 80 ms | release |
| Hover server result → rendered | 40 ms | 100 ms | release |
| Definition result → navigation | 60 ms | 150 ms | release |
| Diagnostics 5k → decorations applied | 8 ms | 20 ms | release |
| Diagnostics render (frame) | 8 ms | 16 ms | merge |
| Workspace search first results (100k files) | 400 ms | 1.5 s | release |
| Quick open first results (100k files warm) | 20 ms | 50 ms | merge |
| Structural search first results (10k files) | 100 ms | 300 ms | release |

### Extensions (M4)

All extension numbers are **proposed** and measured in S8; none is sourced.

S8 protocol: report host binary size by feature set; cold start split engine/deserialize/
instantiate/first-call; RPC round-trip p95; fuel, epoch and memory-limit stop latencies on loop/alloc
fixtures; 10-ext/5-active RSS; kill→reactivate time. Every value uses the §6 schema and ≥30 runs.

| Metric | Target (proposed; S8) |
|---|---|
| Host cold start | ≤ 150 ms (proposed; S8) |
| RPC round trip (local) | ≤ 2 ms p95 (proposed; S8) |
| 10 extensions / 5 active overhead | ≤ 100 ms startup, ≤ 64 MB (proposed) |
| Extension loop stop latency | ≤ 50 ms after deadline (proposed) |
| Crash restart → extensions re-activated | ≤ 1 s (proposed) |

## 3. Definitions

- **First window:** first painted frame with chrome (no editor content required).
- **Interactive:** a synthetic keypress is accepted and a character is painted within the same
  frame budget; measured by injecting a key and waiting for a paint counter.
- **Keystroke → paint:** timestamp of platform key event → timestamp of the frame containing the
  caret/text change (NSH trace event; fallback: OS-level screen capture at 120 Hz).
- **First screen (file):** time from open request to the first frame with ≥ 1 line of the file.
- **RSS / units:** MB = 10^6 bytes, MiB = 2^20 bytes. We budget in MB (RSS); vendor footprint
  figures in MiB are cited as-is and never converted or mixed. Report both RSS and footprint on
  macOS.
- **Idle CPU:** 60 s sample after 5 s idle, no cursor blink counted (blink is platform).
- All wall-clock metrics report p50/p95/p99 over ≥ 30 runs (startup ≥ 50 runs) on a quiet machine;
  outliers beyond 3× median are reported, not silently dropped.

## 4. Harness

### Layers

1. **Microbenches (Divan):** `scode-doc` diff/UTF-16, `scode-index` query ranking, `scode-search`
   matcher, `scode-lsp` framing/positions, `scode-syntax` parse/query. Budget: < 5 s per crate in CI.
2. **Criterion benches:** heavier editor/index paths; nightly + PR label.
3. **Instruction counts (iai-callgrind):** six hot kernels per crate; stable in CI containers; gate
   ±2% on PRs.
4. **App harness (`scode-bench` binary + NSH test driver):** launches the real app with a fixture,
   injects commands via a test IPC (or NSH test steps), samples frame times from tracing, writes
   JSON + markdown. Runs on macOS self-hosted and Linux Xvfb/lavapipe.
5. **Process startup:** `hyperfine` against the packaged app with a marker file/event; 50 runs.
6. **Memory:** `dhat` (dev), `/proc/self/smaps` (Linux), `footprint` (macOS); allocation counts for
   hot paths.
7. **NSH in-tree:** `nsh-base` editor benches + `examples/bench/jank` budgets, run per NSH bump
   (real-font variants; the in-tree `editor/bench.rs` uses a fake 8 px/char measure).
8. **Search harness:** Criterion `grep_bench`/`fuzzy_search_bench`; dual-corpus comparison against
   `rg` (many-small-files and few-large-files) with matched-line-count assertions; Esc-cancel
   latency on normal files and a 100 MB single-line file; bigram candidate filter measured before
   adoption. NSH's in-tree `editor/bench.rs` uses a fake 8 px/char measure; pair it with real-font
   S4 runs before any large-mode claim.

### Methodology borrowed from nsh-perf-bench

`longbridge/nsh-perf-bench` has **no license**: copy its methodology, never its code. Use its phase
schedule (warmup/measure/cooldown), `Metrics` fields (work-start→draw-end, timeout frames,
applied→frame latency), metadata capture (commit, dirty flag, binary SHA-256) and ≥3 interleaved
full runs. Its finance numbers are context, not scode baselines.

### Result schema

```json
{
  "schema": 1,
  "commit": "…",
  "date": "2026-12-14",
  "machine": {"id": "m1-8c", "cpu": "…", "ram_gb": 16, "os": "macOS 27"},
  "build": {"profile": "release", "lto": "thin", "pgo": false, "features": ["…"]},
  "scenario": "keystroke_10k",
  "metric": "keystroke_to_paint_ms",
  "fixture": "10k-rust",
  "unit": "ms",
  "samples": [ … ],
  "p50": 0, "p95": 0, "p99": 0,
  "method": "docs/prd/100-performance.md#3-definitions"
}
```

Stored under `benchmarks/results/<machine>/<date>-<commit>.json`; a summary table is regenerated and
committed for releases only.

### Fixtures

- Synthetic: 1k/10k/100k/1M-line Rust/TS, 10 MB and 100 MB files, 5 MB single-line JSON, mixed
  UTF-8 (CJK, emoji), CRLF.
- Real: `vscode`, `zed`, `rust` (submodule) at pinned commits; 100k-file synthetic tree.
- Editing traces: `josephg/editing-traces` replayed through the app harness.
- LSP: mock server with scripted latency; rust-analyzer on `rust` fixture; tsserver on `vscode`.
- Index: 100k/500k synthetic file trees; `fff`'s own fixtures if licensing allows (MIT, attribute).

## 5. CI gates

| Job | Trigger | Gate |
|---|---|---|
| `cargo test` | every PR | correctness |
| Divan microbenches | every PR | ±5% vs base branch (statistical, retry 2×) |
| iai-callgrind | every PR | ±2% instructions on hot kernels |
| App smoke perf (10k lines) | every PR | keystroke p95 ≤ 16 ms, startup p95 ≤ 500 ms |
| Full budgets | nightly + release | §2 hard failures block release |
| Memory regression | nightly | +10% RSS blocks release |
| Startup | nightly | +10% blocks release |
| Perf on Windows | weekly | report only until M5 |

Noise policy: PR jobs run in containers with fixed CPU quota; wall-clock PR gates use 3-run medians
and a 5% tolerance; instruction counts are the tiebreaker. Nightly runs on dedicated hardware
(self-hosted) with turbo off where possible; cloud runs are reported but do not gate.

Tiers: the PR/M1 smoke gate (`startup p95 ≤ 500 ms`) is the hard-fail bound, not the product
target; the release gate remains p95 ≤ 300 ms (§2). M1 exit inherits the smoke tier; do not report
the smoke number as the product budget.

## 6. Profiling workflow

1. Reproduce with the app harness and a named fixture; record a trace (`tracing` + `--trace`).
2. If frame time: capture with Instruments (macOS) / `perf` (Linux) / WPA (Windows); look for
   layout, text measure, JS turns, allocation.
3. If CPU in Rust: `samply` or `cargo flamegraph`; check allocations with `dhat`.
4. If I/O: strace/ETW; check watcher storms and fsync.
5. Write a one-page report: fixture, before/after, method, regression risk, follow-up.
6. Add a bench if the path was not covered; a fix without a bench is incomplete.

## 7. Optimization playbook (ordered by expected value)

1. **Do less on the hot path:** fewer nodes, fewer text measures, fewer calls; batch and coalesce.
2. **Move work off the engine thread:** highlighting, diff, search, LSP, disk.
3. **Cache with revisions:** token spans, line index, fuzzy results, resolved config; invalidate
   precisely.
4. **Avoid copies:** `Arc<str>` for text payloads, borrowed slices for viewport queries, shared
   snapshots; never clone a document to read a line.
5. **Data structures:** ropey chunks (Editor), prefix sums for lines, smallvec for ranges, interned
   language ids/styles, bitsets for masks.
6. **SIMD/memchr:** search and whitespace scanning; `memchr` crate; measure on target CPUs.
7. **Allocator:** evaluate `mimalloc` (fff uses it) vs system; measure RSS and p99 before adopting.
8. **Build:** thin LTO, codegen-units=1, `target-cpu=native` only for local benchmarks (never
   shipped), PGO/BOLT after M5 with profiles from the app harness.

Forbidden: disabling features in benchmark builds, benchmarking debug builds, comparing different
fixtures, reporting only p50, hiding outliers.

## 8. Known performance risks (from research)

- NSH native (GTK) backend: sustained 20k updates/s measured **73–78% of a core vs ~27% on GPUI
  Fast**, 1k animated boxes 40–52% vs ~15%, tab switch 22 ms vs ~5 ms (nsh-perf-bench, Linux).
  Pango measure was 67% of engine samples; GTK keeps one widget per node. This is why ADR-0009
  makes GPUI a leading candidate and why every list must be virtualized.
- `Editor.onChange` whole-value copies may dominate at 200k lines (S4). Source review found a
  stronger issue: the Editor allocates the whole text per edit and keeps up to 64 unechoed copies in
  uncontrolled mode (≈640 MB at 10 MB); the upstream delta/ack patch is the M1 gate (ADR-0002, R3).
- `fff` keeps an index resident; cap memory and measure at 100k/500k files. Audit its process-wide
  SIGSEGV handler and default `libgit2` feature before adoption (N1). It also pins a release-candidate
  `notify` fork; watcher tests must run on all three OSes before M3.
- QuickJS heap/sandbox limits are not hit by design (visible node budget < 1,500), but verify.
- LSP servers dominate completion latency; our overhead budget is ≤ 5 ms.
- Linux software rendering (llvmpipe) in CI is not representative; use it only for correctness.

## 9. Acceptance criteria

1. The app harness produces the §2 metrics on macOS arm64 and Linux x86_64 from a clean build.
2. PR gates run in < 15 min total and are stable (no flaky perf failures over 20 consecutive runs).
3. Release checklist includes a signed perf report with raw samples.
4. Every hard-fail budget has an owner and a linked bench/fixture.
5. A regression > 10% has a written post-mortem within one week.

## 10. Appendix — trace event vocabulary

The harness and dev traces use these event names; fields are stable across releases or versioned.

| Event | When | Fields |
|---|---|---|
| `scode.launch` | process start | `version`, `backend` |
| `scode.window.first_frame` | first chrome frame | `ms_since_launch` |
| `scode.interactive` | first accepted keypress | `ms_since_launch` |
| `scode.key` | key event | `key`, `code`, `mods`, `doc`, `rev` |
| `scode.edit` | transaction applied | `doc`, `rev`, `edits`, `bytes` |
| `scode.frame` | painted frame | `seq`, `ms`, `dirty_rows` |
| `scode.doc.open` | file opened | `path`, `bytes`, `lines`, `ms` |
| `scode.doc.save` | save committed | `path`, `bytes`, `ms`, `fsync` |
| `scode.lsp.request` | request sent | `server`, `method`, `id`, `rev` |
| `scode.lsp.response` | response received | `server`, `id`, `ms`, `stale` |
| `scode.lsp.diag` | diagnostics applied | `server`, `doc`, `count`, `ms` |
| `scode.index.scan` | index build | `root`, `files`, `ms`, `rss` |
| `scode.search` | search run | `kind`, `files`, `matches`, `ms`, `cancelled` |
| `scode.ext.call` | extension call | `id`, `method`, `ms`, `fuel`, `status` |

Rules: events are local, sampled (1:1 in dev, 1:100 in release), and never include file contents.
The perf harness reads these names; renaming is a breaking change to `benchmarks/`.
