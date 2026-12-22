# Brief W6-search — `crates/scode-search` (+ `specs/tla/SearchCancel.tla`)

Worktree: `/home/thragg/nsh/scode-wt-w6-search` (branch `opt/w6-search`).
Scope: `crates/scode-search/**`, `specs/tla/SearchCancel.tla`, `specs/tla/SearchCancel.cfg`, ONE table row each in `specs/tla/README.md` (spec index + traceability) (+ report `research/notes/W6-search.md`).

## Environment (headless VM "usr1")
- `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"` in every shell. `rg` is at `/home/thragg/.pi/agent/bin/rg`.
- **Private target dir, never `/tmp`**: `export CARGO_TARGET_DIR=$HOME/cache/w6-search-target`. Fixture trees under `$HOME/cache/w6-search-fixtures`.
- `references/` clones live ONLY in `/home/thragg/nsh/scode/references/<name>` (absent in your worktree). Authoritative crate sources: `~/.cargo/registry/src/*/<crate>-<version>/`. The TLA jar is at `/home/thragg/nsh/scode/specs/tla/tla2tools.jar` (gitignored); run TLC with `TLA2TOOLS_JAR=/home/thragg/nsh/scode/specs/tla/tla2tools.jar ./run.sh` from your worktree's `specs/tla` (Java 21).

## Hard rules (AGENTS.md + docs/project-structure.md §3)
- Scope: ONLY the paths above plus your report. Never touch root `Cargo.toml`, other crates, `docs/`, `references/`, or git state other than the one commit named below.
- Dependencies via `workspace = true`: `scode-proto`, `scode-doc`, `scode-syntax`, `scode-index`, `grep-searcher`, `grep-regex`, `regex`, `memchr`, `ignore`, `ast-grep-core`, `ast-grep-language`, `serde-saphyr`. Dev: `scode-languages`, `tempfile`, `proptest`, `divan`, `serde_json`. **Not allowed**: nucleo-matcher (M2), globset directly (use `ignore::overrides`), memmap2 directly (use `grep_searcher::MmapChoice`), any network crate, tokio (the search pool is std threads). A missing pin -> STOP and report with the crates.io citation.
- Crate-level attribute `forbid(unsafe_code)` and `deny(missing_docs)` in `src/lib.rs`; every public item documented; `ScodeResult<T>` everywhere; NO panic on public or file-content input (no `unwrap`/`expect`/`assert` outside `#[cfg(test)]`; checked arithmetic on file sizes/offsets; malformed regex/glob/YAML/pattern -> `E_PARSE`).
- Dependency direction: `cargo tree -p scode-search -e normal --prefix none | awk '{print $1}' | sort -u` must contain none of: nsh, tokio, lsp-types, nucleo, memmap2, globset as a direct dep (transitive via ignore is fine — say so). `scode-search` uses `scode-index` and `scode-syntax`; never the reverse (project-structure §3 rule 3).
- Performance: every budget needs a Divan bench (`benches/search_bench.rs`, `harness = false`) or an integration timing on a generated fixture, a measured number, and a written fallback. Never invent a number.
- Verification (all must pass):
  ```sh
  cargo fmt -p scode-search && cargo fmt -p scode-search -- --check
  cargo test -p scode-search
  cargo clippy -p scode-search --all-targets -- -D warnings
  cargo bench -p scode-search --no-run
  RUSTDOCFLAGS="-D warnings" cargo doc -p scode-search --no-deps
  cd specs/tla && TLA2TOOLS_JAR=/home/thragg/nsh/scode/specs/tla/tla2tools.jar ./run.sh   # all 5 specs green
  ```

## Skills to read first (absolute paths; also installed under ~/.config/opencode/skills/)
- /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-shared-work/SKILL.md (per-key initialisation, ordered worker queues, **cancellation**, bounded pending results — your pool design)
- /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-parallel-cache/SKILL.md (morsel-driven parallelism vs sharding; walker pool sizing)
- /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-succinct-structures/SKILL.md (result sets, bitsets for per-file match ranges)
- /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-string-perf/SKILL.md (no String per match; borrowed line slices into the sink)
- /home/thragg/nsh/scode/references/hmziqrs-ai/testing/parity-testing/SKILL.md (the `rg` dual-corpus parity harness)
- /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-guardrails/SKILL.md

## Required reading
- `docs/prd/090-workspace-io.md` §5 (workspace search: grep-searcher + grep-regex, `ignore` walker, Sink callbacks per match, walker per file, mmap off by default, >5 MB / NUL skip, results in walk order, cap 10k -> truncated, first results <= 1.5 s on 100k files).
- `docs/prd/050-syntax-intel.md` §6 (ast-grep structural search: pattern + YAML rule (`rule`: pattern/kind/inside/has/not, `constraints`, `fix`), languages, modes, results with captures, rewrite dry-run, fuel = 2M visits/file, API sketch with `StructuralQuery`/`StructuralMatch`/`search(index, q, sink, cancel)`) and §10.4/§10.6.
- `docs/prd/010-product-scope.md` F-03 (palette: fuzzy over >= 100 commands <= 16 ms per keystroke at 10k entries), F-60, F-62.
- `docs/prd/100-performance.md` §2 (workspace search first results p50 400 ms / p95 1.5 s on 100k files; structural search first results p95 300 ms on 10k files, full <= 8 s), §4 item 8 (search harness: dual-corpus comparison against `rg` with matched-line-count assertions; Esc-cancel latency on normal files and a 100 MB single-line file).
- `docs/prd/120-testing-and-tla.md` §3–§4 (**SearchCancel.tla is required before the code**: workers, cancel, stale results; invariants "no results after cancel acknowledged; bounded queue").
- `research/rust-search-audit.md` §1–§3, §6 (exact crates; bigram prefilter as fallback only; mmap policy; nucleo deferred).
- `crates/scode-index/src/lib.rs` (the `FileIndex` trait and `PathMatch`; consume it, do not re-walk when an index is supplied — fall back to `ignore` only when the caller passes `None`), `crates/scode-syntax/src/{token,document}.rs` (LanguageId; reuse `scode_syntax::Registry` for language detection), `crates/scode-doc/src/coords.rs` (byte<->UTF-16 for result ranges — do NOT write a second mapper).
- `~/.cargo/registry/src/*/ast-grep-core-0.51.4/src/` (`AstGrep`, `Pattern`, `Rule`, `Node`, tree walk/visit APIs) — ast-grep-core has NO serde feature: parse YAML rules into YOUR `RuleSpec` with `serde-saphyr`, then build `ast_grep_core::Rule` programmatically.

## Contract
- `cancel.rs`: `pub struct CancelToken(Arc<CancelState>)` with `new()`, `cancel()`, `is_cancelled()`, `generation() -> u64` (bumped on cancel; a stale result carries a generation < current), `child()` tokens; no allocation per check.
- `text.rs`: `TextQuery { pattern, case: Case::Smart|Sensitive|Insensitive, whole_word: bool, is_regex: bool, include: Vec<String>, exclude: Vec<String>, max_results: usize (default 10_000), follow_symlinks: bool }` with `validate() -> ScodeResult<()>` (regex/glob compile errors -> `E_PARSE`); `pub trait MatchSink { fn on_file(&mut self, path) -> bool; fn on_match(&mut self, m: FileMatch) -> bool; fn on_file_done(&mut self, path, matches); fn truncated(&self) -> bool }` (returning `false` stops); `FileMatch { path, line: u32, column_utf16: u32, range: TextRange (UTF-16, half-open), line_text: Box<str> or borrowed }`; `pub fn search_text(index: Option<&dyn FileIndex>, root, q, sink, cancel, workers: usize) -> ScodeResult<SearchReport { files, matches, truncated, cancelled, elapsed }>`: walker = `ignore::WalkBuilder` parallel (or the index's path list when supplied), `grep_searcher::SearcherBuilder` with `MmapChoice::never()`, binary detection (> 5 MB or NUL in the first 8 KB -> skip), include/exclude via `ignore::overrides`, literal fast path via `grep_searcher`'s fixed-string + `memchr` when `!is_regex`; results in walk order; cancel checked per match (sink) and per file (walker); after `cancel()`, **no worker thread is running within 200 ms** (test).
- `structural.rs`: `LangId` (reuse `scode_syntax::LanguageId` + a map to `ast_grep_language::SupportLanguage`), `StructuralQuery { language, pattern: String, rule: Option<RuleSpec> }`, `RuleSpec` (serde-saphyr `Deserialize`: `pattern`, `kind`, `inside`, `has`, `not`, `all`, `any`, `matches`, `constraints` (regex on captured text)) -> `ast_grep_core::Rule`, `StructuralMatch { path, range: TextRange (UTF-16), matched_text, captures: Vec<(String, TextRange)>, fix_preview: Option<String> }`, `search_structural(index, q, sink, cancel, workers) -> ScodeResult<SearchReport>`; **fuel**: count tree nodes before matching (or pre-walk) and refuse > 2_000_000 with `Err(E_UNSUPPORTED, "rule too expensive")`; check cancel every 2k nodes; files > 2 MB skipped unless `opt_in_large`; rewrite = dry-run diff via `scode_doc::diff_strs` + an `ApplyPlan` handed back to the caller (never writes files).
- `palette.rs`: `PaletteMatcher::new(items: &[&str])`, `match_query(&self, q, limit) -> Vec<(usize, f32)>` — a subsequence scorer over `memchr` (in-crate original, MIT; smart-case; word-boundary bonuses); if `scode_index` exposes its scorer publicly, reuse it and say so. Bench `palette_10k_entries` <= 16 ms per keystroke (p95) over 10k command strings.
- `lib.rs`: re-exports; `SearchReport` and `SearchEvent` typed for the UI boundary; no UI types.

## TLA+ (PRD 120 §3: write the spec FIRST, run TLC before the code is trusted)
- `specs/tla/SearchCancel.tla`: state `<<queries, workers, inflight, cancelled, emitted, queue>>` with actions named after the Rust functions: `Start`, `Enqueue`, `Work`, `Emit`, `Cancel`, `DropStale`, `Finish`; invariants `NoEmitAfterCancel` (a result is emitted only for the current generation), `QueueBounded` (`queue <= MaxQueue`), `NoWorkerAfterCancelAck` (`cancelled /\ acknowledged => workers = {}` or the bounded version), plus `TypeOK`; cfg with `MaxQueue = 2`, `Workers = 2`, `MaxGen = 2` sized for < 10^6 states. Run TLC: must be green; then **mutation check** per `specs/tla/MUTATION.md`: break one guard (e.g. let `Emit` ignore the generation), confirm TLC fails, record the failure line in your report (do not commit the mutation). Add the two README rows (spec index: `SearchCancel.tla | search workers, cancellation, stale results | TLC green (bounds) — states generated / distinct`; traceability: `Cancel`/`DropStale` -> `scode_search::cancel::CancelToken::cancel` / `text::search_text` sink check, property test `cancel_props`).
- Property tests named after actions: `cancel_props` (random Start/Enqueue/Work/Cancel/DropStale sequences against the Rust pool with a mock sink: after `cancel()` + ack, zero emissions; queue never exceeds the bound), `stale_results_dropped`.

## Budgets — Divan `benches/search_bench.rs` on a generated 100k-file tree (many small files, mixed languages, ~1 KiB each) and a 10k-file tree for structural
| metric | budget |
|---|---|
| `search_text_100k_first_results` (time to first `on_match`, cold walker) | p50 <= 400 ms, p95 <= 1.5 s |
| `search_text_100k_full` (`fn main` literal, regex variant) | report |
| `search_structural_10k_first_results` (`fn $NAME($$$ARGS) { $$$BODY }` in Rust files) | p95 <= 300 ms |
| `search_structural_10k_full` | <= 8 s |
| `palette_10k_entries` | <= 16 ms per keystroke p95 |
| `cancel_latency_100mb_single_line` (cancel mid-file on a 100 MB single-line file; Esc-cancel latency) | <= 50 ms; no worker alive after 200 ms |
| `rg_parity` (integration test, not a bench): line counts for 5 queries x 2 corpora equal `rg --json` counts | exact equality |
Written fallback if `search_text_100k_first_results` misses: the audit's bigram prefilter over the index (measure before/after, keep only if it wins).

## Correctness
- `rg` parity: 5 queries (literal, case-insensitive, whole-word, regex, include-glob) x 2 corpora (many-small, few-large) -> matched-line counts equal `rg --json` counts exactly; report the table.
- Cancel: no emission after ack; all worker threads joined within 200 ms (test with a mock sink that cancels at match 1k); Esc-cancel on the 100 MB single-line file <= 50 ms.
- Binary/size skip; symlink policy; `.gitignore` honoured through `ignore` (test with a tempdir containing a `.gitignore`).
- Structural: 20 canonical patterns across Rust (and JSON if ast-grep supports it) -> expected match counts on a committed fixture; YAML rule with `inside`/`has`/`not` + `constraints`; a catastrophic pattern (nested `$$$` variables) stopped by the fuel budget with `E_UNSUPPORTED`; rewrite preview equals `diff_strs(old, fixed)`.
- Invalid regex/glob/YAML -> `E_PARSE` with a message carrying the offending text (no panic).
- `DropStale`: a result from generation N-1 is never emitted after `Cancel` bumped to N.

## Deliver
1. Report `research/notes/W6-search.md` (<= 70 lines): files, API summary, dependency-direction output, TLC result (states generated/distinct) + the mutation-check failure line, test counts, bench table (name, fixture, median/p95, budget, verdict), the `rg` parity table, honest misses with the written fallback, open questions, reviewer focus.
2. Commit on your worktree branch (DO NOT push): `git add crates/scode-search specs/tla/SearchCancel.tla specs/tla/SearchCancel.cfg specs/tla/README.md research/notes/W6-search.md && git commit -m "feat(scode-search): text + structural search with cancellation; SearchCancel.tla"`.
3. Notify: `hc send t5g 'w6-search: DONE <one-line summary with the key budget numbers and the TLC result>'` (or `w6-search: BLOCKED <reason>`).
Do NOT start subagents.
