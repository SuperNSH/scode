# Track L — search, index and perf harness cores

| | |
|---|---|
| Status | Research input (not a spec) |
| Owner | Track L audit |
| Last updated | 2026-12-14 |
| Depends on | docs/prd/030-architecture.md, docs/prd/090-workspace-io.md, docs/prd/100-performance.md, docs/adr/0010-file-index.md |
| Sources | references/ripgrep, references/memchr, references/regex, references/nucleo, references/nsh-perf-bench (read 2026-12-14); references/fff cross-check only |
| Verdict | Keep fff for paths/quick-open only; use grep-searcher + grep-regex directly for workspace text search; nucleo/frizbee stay behind the index trait; copy harness method, not code, from nsh-perf-bench |

Labels used below: **[VERIFIED]** = read at the cited file:line. **[MEASUREMENT]** =
a number in a committed results file (dated, historical unless re-run).
**[CLAIM]** = vendor/upstream documentation claim, not re-measured here.
**[PROPOSAL]** = this audit's recommendation; budgets stay in docs/prd/100-performance.md.

## Verdicts at a glance

| Question | Answer | Evidence |
|---|---|---|
| Workspace text engine | `grep-searcher` + `grep-regex` directly in `scode-search`; fff-grep is a slice-only fork | references/ripgrep/crates/searcher/src/searcher/mod.rs:658,756,823; references/fff/crates/fff-grep/src/lib.rs:5 |
| In-file regex | `regex` crate for `&str`; `regex-cursor` only inside the NSH Editor rope search | references/regex/src/regex/string.rs:150,281; references/nsh/Cargo.toml:171 |
| Fuzzy quick-open | fff's `neo_frizbee` via fff-search v1; nucleo only if MPL-2.0 is accepted | references/fff/Cargo.toml:42; references/nucleo/Cargo.toml:7 |
| Index walk/ignore | `ignore` crate walker/matchers (fff's `ripgrep` backend already does this) | references/fff/crates/fff-core/src/walk/ripgrep.rs:23-32 |
| Perf harness | Divan/Criterion + 100-style app harness; steal nsh-perf-bench metadata/stats method | references/nsh-perf-bench/scripts/run.sh:43,59; references/nsh-perf-bench/core/src/lib.rs:411-423 |

## 1. Workspace search — ripgrep internals

Crates (all **[VERIFIED]**, Unlicense OR MIT, references/ripgrep/Cargo.toml:14):
`ripgrep 16.0.0` (Cargo.toml:3), `grep-searcher 0.1.18`, `grep-regex 0.1.15`,
`grep-matcher 0.1.10`, `grep 0.4.2`, `ignore 0.4.35`, `globset 0.4.22`,
`grep-pcre2 0.1.11` (each crates/*/Cargo.toml:3).

### Streaming model

- Three entry points on one `Searcher`: `search_path` (mod.rs:658),
  `search_reader` (mod.rs:756), `search_slice` (mod.rs:823).
- Reader path is incremental: a 64 KiB rolling line buffer
  (references/ripgrep/crates/searcher/src/line_buffer.rs:6) feeds matches as
  they are found; it does not read the whole input first — except multi-line
  mode, which necessarily fills a heap buffer (mod.rs:994,1042 fill_multi_line_*).
- Push model: the `Sink` trait (references/ripgrep/crates/searcher/src/sink.rs:102)
  gets `matched()`/`context()` callbacks; returning `Ok(false)` stops the
  search immediately and `finish` is called (sink.rs:124-130). This is the
  cancellation seam scode needs — the sink checks the search token per match.
- Config surface already fits an IDE: `multi_line` (mod.rs:391), `heap_limit`
  (mod.rs:460), `memory_map` (mod.rs:498), `max_matches` (mod.rs:586),
  `max_bytes`, context lines, `invert_match`, binary detection, BOM/encoding
  transcoding (mod.rs:521-540).
- Parallel walk: `build_parallel().run(...)` with one cloned worker per
  thread (references/ripgrep/crates/core/main.rs:165-224; worker-per-thread
  rationale at references/ripgrep/crates/core/search.rs:228-239). CLI
  cancellation is only `quit_after_match`/broken-pipe via `WalkState::Quit`
  (main.rs:224) — **there is no token/deadline in the CLI layer**.

### mmap vs read

- Default is `MmapChoice::never()`; `auto()` is `unsafe` and deliberately
  disabled on macOS (references/ripgrep/crates/searcher/src/searcher/mmap.rs:49,54,73);
  the CLI picks auto only heuristically (references/ripgrep/crates/core/flags/hiargs.rs:249-250).
- Safety contract: searching a file-backed map while the file is truncated
  can SIGBUS (mod.rs:490-497 warning). An editor must not mmap files that
  editors save concurrently in place.
- **[MEASUREMENT, historical]** benchsuite run 2022-12-16 (rg 13.0.0, i9-12900K,
  runs/2022-12-16-archlinux-duff/README.md): `linux_literal` rg = 0.085 s vs
  `rg (mmap)` = 0.322 s (runs/2022-12-16-archlinux-duff/summary). mmap lost on a
  many-small-files corpus in a fresh process. Do not generalize to warm,
  slice-resident editor buffers — but do not enable mmap by default either.

### Reuse directly vs fff-search

| | grep-searcher (ripgrep) | fff-grep / fff-core grep |
|---|---|---|
| Entry points | path, file, reader, slice (mod.rs:658,756,823) | slice only: "no file/reader/mmap search" (fff-grep/src/lib.rs:5; search_slice at fff-grep/src/searcher/mod.rs:122) |
| Streaming/cancel | Sink `Ok(false)` per match (sink.rs:124) | Sink exists, but caller must supply the whole `&[u8]` |
| Big-corpus speed trick | rescan every file per query | bigram candidate filter (fff-core/src/grep/grep.rs:337,352) |
| Extra baggage | encoding_rs, memmap2 (inside searcher) | LMDB/heed, libgit2-or-gix, watcher constellations come with fff-search |

- **[PROPOSAL]** v1: `scode-search` depends on `grep-searcher`+`grep-regex`
  directly; fff supplies only the path index. Copy fff's bigram prefilter
  idea later *only if* the 100k-file re-query budget fails (see §7 text).
  This reverses the fff-analysis verdict of defaulting text search to fff;
  the slice-only API (fff-grep/src/lib.rs:5) is the reason.
- Cancellation granularity to implement in the wrapper: token check in
  `Sink::matched/context` (per line), between files in the walk visitor, and
  a result cap (`max_matches`, mod.rs:586). A single pathological regex on a
  single huge line is **not** preemptible by this API — mitigate with the
  size limits in §2 and by searching editor buffers as slices, never mmap.

## 2. Regex engine choice

| Engine | Use | Why | Limits |
|---|---|---|---|
| `regex 1.13.2` (references/regex/Cargo.toml:3) | in-file `&str` find/captures | ergonomic `find`/`captures` (string.rs:281,404); default features `std,perf,unicode` (Cargo.toml:51) | no backrefs/lookaround, worst-case O(m·n) guaranteed (references/regex/README.md:5-9) **[CLAIM by design]** |
| `grep-regex 0.1.15` over `regex-automata 0.4.19` | workspace/file search | implements `Matcher` (matcher/src/lib.rs:546,571 `find_at`); literal extraction, line-terminator/CRLF/word handling (config.rs:170-255) | see limits below |
| `regex-automata` meta `Regex` directly | not in v1 | `find`/`captures`/`is_match` (meta/regex.rs:531,557,583), `Input::span/anchored` (util/search.rs:206,342) — powerful, but grep-regex already wraps it | NFA default 10 MiB (meta/regex.rs:3223), hybrid cache 2 MiB (meta/regex.rs:3239) |
| `regex-cursor 0.1.5` | rope search in NSH Editor only | reads rope chunks in place, no whole-text copy; linear-time (references/nsh/crates/nsh-base/src/editor/search.rs:5-15) **[CLAIM]** | bundled automata port — watch duplicate versions (030 rule 3) |
| `fancy-regex` / PCRE2 | **avoid v1** | backrefs/lookaround via backtracking breaks the linear-time guarantee; PCRE2 is a C dependency (grep-pcre2 Cargo.toml:16 dep `pcre2 = "0.2.6"`) | catastrophic-backtracking surface; no clone of fancy-regex exists in references/ **[VERIFIED absence]** |

- `regex-cursor` is not in the listed clones; verified in consumers:
  references/nsh/Cargo.toml:171 (`regex-cursor = "0.1.5"`), helix re-export at
  references/helix/helix-stdx/src/rope.rs:5-7, helix-stdx/Cargo.toml:19.
  NSH compiles once per query and re-searches only edited lines when the
  pattern is line-local (editor/search.rs:5-45) — copy that pattern, not the crate boundary: `scode-search` must not depend on a rope type (030 forbidden column).
- Sizes/limits **[VERIFIED]**: grep-regex CLI defaults are generous —
  `size_limit` 100 MiB, `dfa_size_limit` 1000 MiB, `nest_limit` 250
  (references/ripgrep/crates/regex/src/config.rs:58-60; setters at
  matcher.rs:209,223,256). The `regex` crate defaults are tighter:
  NFA 10 MiB + hybrid cache 2 MiB (references/regex/src/builders.rs:53-54;
  setters :690,733,774).
- **[PROPOSAL]** scode-search matcher settings: pattern ≤ 4096 bytes
  (reject longer with a user error), `size_limit(10 MiB)`,
  `dfa_size_limit(4 MiB)`, `nest_limit(250)` (keep parser default),
  `unicode(true)`, `multi_line(false)` by default, `crlf(true)` only when
  the buffer is CRLF. Compile once per query; keep one
  `regex_automata::meta::Cache` per worker thread (meta/regex.rs:2444).
  Patterns needing backrefs/lookaround return the regex error verbatim —
  no silent engine swap.
- `memchr 2.8.4` (references/memchr/Cargo.toml:3, license :14) is the literal
  fast path under both engines: `memchr` (src/memchr.rs:27) and
  `memmem::Finder` with AVX2/SSE2/NEON dispatch
  (src/memmem/searcher.rs:79-98; Finder at src/memmem/mod.rs:384, find :421,
  linear-time/constant-space claim at :398-410). Depend on it directly only
  for the editor literal prefilter; otherwise it arrives transitively.

## 3. Fuzzy matching — nucleo vs fff frizbee

| | nucleo 0.5.0 / nucleo-matcher 0.3.1 | neo_frizbee 0.13.3 via fff |
|---|---|---|
| License | **MPL-2.0** (references/nucleo/Cargo.toml:7; matcher/Cargo.toml:7) | MIT via fff (fff-core/Cargo.toml:5) |
| Low-level API | `Matcher::new` (~135 KB scratch, matcher/src/lib.rs:113,152); `fuzzy_match` O(mn) w/ greedy fallback (lib.rs:204), `fuzzy_indices` only for rendering (:218) | `Matcher::new(needle,&config)` batch `match_list` (fff-core/src/score.rs:353,2420) |
| Query syntax | `Pattern::parse` atoms: `CaseMatching` (:15), `Normalization` (:32), `AtomKind` Fuzzy/Substring/Prefix (:46) in matcher/src/pattern.rs | fff query parts + typo tolerance in score.rs |
| Async/cancel | high-level `Nucleo` worker pool: `tick(timeout)` recommends 10 ms (src/lib.rs:393-395), `restart()` sets AtomicBool canceled (:365-366,280) | synchronous batch over resident index; cancellable between chunks in fff-core |
| Path tuning | `Config::DEFAULT` (matcher/src/config.rs:34), `match_paths()` (:60); scoring constants SCORE_MATCH=16, BONUS_BOUNDARY=8 (matcher/src/score.rs:6,20) | filename-vs-path weights, recency tie-break (fff-core/src/score.rs:925,929,2509) |

- **[CLAIM]** nucleo-matcher docs warn calling it directly in a UI loop over
  >100 items "will be very slow" — use the high-level crate
  (matcher/src/lib.rs:8-12). Its bench compares against skim's
  `fuzzy-matcher` on a Linux checkout (references/nucleo/bench/Cargo.toml,
  bench/src/main.rs:1-15); no numbers are committed in the clone.
- **[PROPOSAL]** quick-open ranking (v1, inside fff wrapper): exact path >
  exact filename > fuzzy filename > fuzzy path, frecency/recency only as
  tie-break within equal fuzzy class (mirrors fff score.rs:2509 test
  `recency_boost_breaks_ties_between_equal_fuzzy_matches`); return ≤50,
  render 12 (090 §4). If the `IgnoreIndex` fallback ever needs fuzzy,
  implement it with `memchr`/bigram-lite scoring in `scode-index` rather
  than adopting MPL-2.0 nucleo — revisit only with explicit legal sign-off.
- Rendering rule borrowed from nucleo: score-only pass for ranking,
  indices pass only for the visible page (matcher/src/lib.rs:218).

## 4. Index — ignore/globset, symlinks, precedence

Precedence **[VERIFIED]**, references/ripgrep/crates/ignore/src/walk.rs:482-503
and dir.rs:553-585 (`matched()`): 1) glob **overrides** win immediately;
2) ignore files in type order `.ignore` > `.gitignore` > `.git/info/exclude`
> global gitignore > explicit files — type beats hierarchy (any `.ignore`
beats every `.gitignore`), deeper files win within a type; 3) file types;
4) hidden. `require_git` (walk.rs:972) gates git rules when no `.git` exists.

Walker defaults **[VERIFIED]**: `follow_links=false`,
`same_file_system=false` (walk.rs:589-590); setters `follow_links` (:778),
`threads(0)`=auto (:797), `same_file_system` (:1034). Root *files* are
followed even when links are off (`follow_links || p.is_file()`, walk.rs:628).
Symlink loops are detected (walk.rs:1946,2087 `check_symlink_loop`), with
extensive broken-symlink edge tests (walk.rs:2971-3028).

Where fff differs **[VERIFIED]**: its `ripgrep` backend sets
`hidden(backend.is_none())`, git flags on, `follow_links(...)`,
`threads(...)` (fff-core/src/walk/ripgrep.rs:23-32), and must hand-skip
`.git/` contents the walker surfaces (walk/ripgrep.rs:59-63). Non-git roots
keep `build_matchers()` rules for incremental re-checks (walk/ripgrep.rs:90-93;
`IncrementalIgnore` at ignore/src/incremental.rs:58, `matched` :237, built by
`WalkBuilder::build_matchers` walk.rs:697). fff also ships a second `zlob`
walker (fff-core/Cargo.toml:69, needs Zig) — two walkers = parity bugs; its
own tests assert `disable_git` also disables exclude/global/`.ignore`
(fff-core/src/walk/mod.rs:398-457). Its watcher hardcodes
`with_follow_symlinks(false)` (fff-core/src/watcher/background_watcher.rs:202)
and special-cases ignore-file names (:471-472).

Bugs to avoid (checklist for scode-index):

1. Wrong precedence: implementing ".gitignore only" or hierarchy-beats-type.
2. Stale matchers: `IncrementalIgnore` snapshots per directory and never
   re-reads edited ignore files (incremental.rs:14-27 docs) — rebuild on
   `.gitignore`/`.ignore`/global change (watcher must surface these).
3. Descending into `.git/` when the workspace root itself is a repo.
4. Re-including hidden files via whitelist without retaining the matcher
   (fff walk/ripgrep.rs:90 comment is exactly this trap).
5. Following directory symlinks by default → duplicates + loops; and
   index/watch disagreement if follow is on for one and off for the other.
6. `parents(true)` leaking ignore rules from above the workspace root.
7. Glob semantics drift: `globset` needs explicit `literal_separator` /
   `backslash_escape` per pattern (builder at crates/globset/src/lib.rs:597,612,617);
   gitignore globs and user include/exclude globs are different dialects.
8. Case-insensitive ignore matching on case-sensitive filesystems (perf +
   false negatives): walk.rs:980 `ignore_case_insensitive`, default off.

**[PROPOSAL]** scode-index: `follow_links=false`, `same_file_system=false`,
`hidden=true` except explicit user setting, `.scodeignore` via
`add_custom_ignore_filename` (walk.rs:846), `require_git(true)` to match
desktop expectations, plus 090's extra dir excludes (`.git`, `node_modules`,
`target`, …) as overrides layer 1 — which outranks every ignore file.

## 5. Perf harnesses — what to copy

### ripgrep benchsuite (CLI process bench)

- Runner: references/ripgrep/benchsuite/benchsuite — defaults warmup=1,
  count=3 (:740,1217-1222), reports **mean ± stdev** plus matched-line counts
  (:956,1274-1291), raw CSV per run. Corpora: Linux tree (many small files)
  and OpenSubtitles (few huge files), constants at benchsuite:20-31.
- It explicitly separates "unfair defaults" from "fair minimum options"
  benches (benchsuite:54-70) and pins `LC_ALL` per tool — locale is a
  first-order variable. **[MEASUREMENT]** 2022 summary format above (§1).
- Copy: dual corpora, line-count correctness assertion per bench,
  environment/tool-version capture, fair-vs-default variants.
  **Do not copy**: n=3 mean±stdev as a gate (too few samples; 100 §3 demands
  ≥30 runs, p50/p95/p99), and process-spawn numbers don't transfer to a
  warm in-process editor.

### nsh-perf-bench (UI frame bench — method only)

- Measures NSH-vs-GPUI frame/CPU/memory over scripted phases, **not search**:
  scenarios quotes/animation/interaction/compute (README §3); closest phases
  are `filter_50k` (core/src/lib.rs:288) and `compute_100k` (:296), each
  wrapped in 3 s warmup/cooldown (:245-311). Percentiles computed in-core
  (`Pct` p50/p95/p99, lib.rs:411-423).
- Runner hygiene **[VERIFIED]** worth copying: default 3 repetitions
  (scripts/run.sh:6), `metadata.json` with git HEAD/dirty flag and SHA-256
  of binaries+locks (run.sh:43-57), `env.txt` capture (:59), 180 s timeout,
  missing-result = hard failure, per-run raw JSON, and `report.py` taking
  the **median of per-run statistics** per cell (scripts/report.py:46,76).
- Do not copy: code (no LICENSE file at repo root **[VERIFIED]**), the
  visible-window/50-minute full run, fps as a quality metric (its own
  README §6 warns quotes fps measures redraw policy), or Linux memory
  (unimplemented there, README §1).

### fff Criterion benches (in-process, closest to scode)

fff-core declares Criterion benches `grep_bench`, `fuzzy_search_bench`,
`bigram_bench`, `memmem_bench`, `glob_bench` (zlob-gated), `layer_bench`,
`parse_bench` (fff-core/Cargo.toml:16-46). **[PROPOSAL]** mirror these names
in `scode-bench` so upstream regressions are comparable.

### scode harness proposal (extends 100 §4, no new numbers invented)

| Layer | Tool | Search/index scenarios | Gate |
|---|---|---|---|
| Micro | Divan | memchr literal scan, matcher `find_at`, ranking | merge (instruction counts) |
| Criterion | Criterion | index query @10k/100k, grep scan first-100-results | merge via iai-callgrind ±2% (100 §1.4) |
| Benchsuite-style | python runner (adapted) | rg-vs-scode-search on linux+subtitles corpora, line-count assert | nightly/release |
| App | NSH test driver | quick-open first results, Esc-cancel latency, index build cold/warm, RSS delta | release (100 §2 budgets) |

Fixtures: 100k-file synthetic tree (090 §4), Linux shallow clone pinned by
commit, one ≥10 MB file, CRLF + CJK file, symlink-loop tree, gitignore
precedence tree (§4 checklist as correctness fixtures, not just perf).
Stats: ≥30 samples, report p50/p95/p99 + max, median-of-runs for tables,
raw JSON + `metadata.json` (commit, dirty, SHA-256 of bench binary) copied
from nsh-perf-bench run.sh method. Search-specific metrics to add:
time-to-first-result (streaming), time-to-complete, cancel latency
(Esc→zero workers), results/s at cap.

## 6. Exact crates for scode-search / scode-index

Versions below are the clones' versions **[VERIFIED]**; pin with `=` in the
workspace lock and let cargo-deny enforce 030 rule 3 (no duplicate majors).

`scode-search` dependencies:

    grep-searcher = "=0.1.18"   # crates/searcher/Cargo.toml:3; brings grep-matcher, memmap2, encoding_rs
    grep-regex    = "=0.1.15"   # crates/regex/Cargo.toml:3; brings regex-automata 0.4, regex-syntax 0.8
    regex         = "=1.13.2"   # references/regex/Cargo.toml:3, default features (Cargo.toml:51)
    memchr        = "=2.8.4"    # references/memchr/Cargo.toml:3 (direct: literal prefilter only)
    ignore        = "=0.4.35"   # walker for on-demand (non-indexed) search; globset 0.4.22 transitive

`scode-index` dependencies:

    fff-search = { version = "=0.12.0", default-features = false, features = ["ripgrep", "gitoxide"] }
    # fff-core/Cargo.toml:53 default=["ripgrep","libgit2"] must be avoided;
    # "gitoxide" is an implicit optional-dep feature via Cargo.toml:86 — verify in spike.
    ignore     = "=0.4.35"      # IgnoreIndex fallback + IncrementalIgnore; fff ws requires 0.4.33 — lock unifies
    globset    = "=0.4.22"      # only for user include/exclude globs (lib.rs:597 builder)

Avoid list (with reason): `zlob` (fff-core/Cargo.toml:69, Zig toolchain);
`libgit2` default feature (fff-core/Cargo.toml:53-54, C lib; gitoxide is the
pure-Rust path); `grep-pcre2`/`fancy-regex` (§2); `regex` feature
`perf-dfa-full` (regex/Cargo.toml perf block — compile time/binary size);
`memchr` feature `logging` (noise); `globset` features `serde1`/`arbitrary`
(unneeded surface); direct `memmap2` (use grep-searcher's `MmapChoice`,
mmap.rs:49 — one safety owner); `nucleo`/`nucleo-matcher` (MPL-2.0, §3);
`notify` direct in scode-index (fff watcher owns it, ADR-0010); `tokio` in
either core (030 layering).

## 7. ADR/PRD changes — exact proposed text

1. docs/prd/090-workspace-io.md §5, replace the Engine bullet (currently
   "fff-search's grep engine…") with:

   > - Engine: `grep-searcher` + `grep-regex` in-process (`scode-search`),
   >   parallel walk via `ignore`; no child process per search, no fff-grep.
   >   Streaming via Sink callbacks; the sink checks the search token per
   >   match and the walk visitor per file, so Esc cancels at line/file
   >   granularity. mmap off by default (`MmapChoice::never()`); opt-in
   >   auto-mmap only for files > 1 MiB on non-macOS, never for files open
   >   writable in the editor. A bigram prefilter over the fff index may be
   >   added only if the 100k-file re-query budget fails in benchmarks.

2. docs/prd/090-workspace-io.md §5, replace the Streaming bullet with:

   > - Streaming: results in walk order with a cursor; UI batches at 30 Hz;
   >   first results ≤ 1.5 s on 100k files; cancel kills workers at match
   >   boundaries (Sink) and file boundaries (visitor) — verified by the
   >   Esc-cancel benchmark in 100 §4. Result cap default 10k
   >   (`search.maxResults`); reaching the cap sets `truncated=true`.

3. docs/prd/030-architecture.md crate table, replace the `scode-search` row's
   Responsibility cell with:

   > Workspace text search (grep-searcher/grep-regex), ast-grep structural
   > engine, result streaming/cancellation | doc, syntax, index, proto | UI, rope types

4. docs/prd/100-performance.md §4 Harness, append to the layer list:

   > 7. **Search harness:** Criterion benches mirroring fff's
   >    (`grep_bench`, `fuzzy_search_bench`, `bigram_bench`) plus a
   >    benchsuite-style CLI comparison against `rg` on two corpora
   >    (many-small-files and few-large-files) with matched-line-count
   >    assertions. Metrics: time-to-first-result, time-to-complete,
   >    Esc-cancel latency, index build cold/warm, RSS delta. Every run
   >    writes raw JSON + metadata (commit, dirty flag, binary SHA-256);
   >    tables are median-of-runs; ≥30 samples per wall-clock metric.

5. docs/adr/0010-file-index.md Consequences, append:

   > - Text search is *not* part of this ADR: `scode-search` uses
   >   `grep-searcher`/`grep-regex` directly (Track L audit,
   >   research/rust-search-audit.md §1). fff-grep's slice-only API
   >   (fff-grep/src/lib.rs:5) and the LMDB/libgit2 baggage stay out of the
   >   search pool. The `features = ["ripgrep", "gitoxide"]` pin relies on
   >   gitoxide being an implicit optional-dependency feature in
   >   fff-core 0.12.0 — confirm at lock time and record the resolved
   >   feature set in the spike notes.

## Open questions for the M1 spike

1. Does `features=["gitoxide"]` resolve as an implicit feature on
   fff-search 0.12.0, and does git status still work without libgit2?
2. grep-searcher re-query latency at 100k files vs fff bigram grep — which
   side of the 1.5 s first-results budget, measured warm?
3. Sink-token cancel latency on a 100 MB single-line file (worst case where
   neither match- nor file-boundary checks fire often).
4. regex-cursor 0.1.5 vs regex-automata 0.4.19 version skew under cargo-deny
   (030 rule 3) when NSH Editor and scode-search are linked together.
5. MPL-2.0: confirm scode's distribution license before any nucleo use.