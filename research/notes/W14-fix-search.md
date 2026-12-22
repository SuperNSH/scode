# W14-fix — close the W13 review findings for search

| Status | Done — 1 CLOSED (L1,0 crit/0 high/0 med in W13), 2 carried PARTIAL deferred, 3 notes deferred |
| Owner | W14 agent |
| Last updated | 2026-12-15 |
| Depends on | `research/notes/W13-review-search.md` (read in full), `research/notes/W12-fix-search.md`, brief `research/briefs/W14-fix-search.md` |

Method: baseline 79 tests green; bench-before, regression tests first (proof below), fix, bench-after (adjacent pairs via `git stash` of `src/`), 185 s re-fuzz of the only failing W13 category (symlink/hidden), full verify. Brief's `scode-wt-w8-fix-search`/branch worktree was absent; executed in session worktree `scode-wt-w14-search` @ `opt/w14-search` 5a92d7e (contains W13 reviews), env per brief (`CARGO_TARGET_DIR=$HOME/cache/w14-search-target`, `TMPDIR=$HOME/cache/tmp`); scratch `$HOME/cache/w14-search` deleted after.

## Findings

| # | Sev | Disposition | Fix (file:line) | Regression test + pre-fix failure (stash proof: `git stash push -- crates/scode-search/src`) |
|---|---|---|---|---|
| L1 explicit symlink-file root missed on index path | LOW | CLOSED | `crates/scode-search/src/text.rs:850` root exception in `index_path_allowed` (`path==root` ⇒ `path.is_file()`, file-name-gated canonical fallback `:831`); `:927` `listing_root_spelling` + `:945` `index_paths` compute canonical/listing root once; docs `text.rs:20,109`, `structural.rs:287` | `l1_index_explicit_symlink_file_root_searched_text` (`tests/w14_regressions.rs:117`): `left: 0 right: 1` "index path must search an explicit symlink-file root even with follow_symlinks=false"; `..._structural` (`:205`): same 0/1; `..._canonical_spelling...` (`:168`): 0/1; `..._hidden_symlink_root_canonical...` (`:309`): 0/1; negative control `:259` passed pre+post. Dir-root generalization (fuzz-found, see below) `:361`: `left: 8 right: 4` |
| M5 100k p50 worst-case (carried PARTIAL) | — | DEFERRED (partial stands) | none | No test. Reason: brief rule 3 whitelist (only L1 for search); bigram/posting index is the PRD-named path / architecture decision. Worst-index bench unchanged (below). |
| L7 language coverage Rust+JSON only (carried PARTIAL) | — | DEFERRED (partial stands) | none | No test. Reason: enabling grammars is a dependency decision (`Cargo.toml` features), owner call. |
| Pool worker-panic latent (owner note, not counted) | note | DEFERRED | none | No public reproducer (W13 fuzz/panic battery clean); brief rule 3 excludes it. Proposed hardening under Owner. |
| Structural `fs::read` after metadata check vs text `read_capped` (info) | info | DEFERRED | none | No reproducer (transient race/special-file swap only). |
| `specs/tla/README.md:21` "four configs" vs five `.tla` files | note | DEFERRED to owner | none (outside scope paths) | Exact amendment text under Owner. |

Extension beyond the reviewer sketch: the sketch covered the symlink branch only; the re-fuzz (below) found dir roots spelled `spacer/../tree` bypassed hidden/dirlink prefix policy entirely (strip fails ⇒ permissive fallback, 8 vs walker 4). `listing_root_spelling` (`text.rs:927`) closes that by filtering under the listing's own root spelling (textual fast path unchanged; canonical ancestor search only when no listed path strips textually).

## Optimization (only L1-tied change) — Divan `BENCH_PCT` p50 medians, before2 (stashed pre-fix) → after2 (final), adjacent runs

Load 6–11 during both (parallel W14 agents; 6 cores), so walker benches are a load control, not attribution; first before-run at load 3.6–7.8 gave worst-index p50-med 733 ms. Index-path filtering is the only changed code path.

| Bench | Before2 | After2 | Δ |
|---|---:|---:|---:|
| `search_text_100k_worst_index_first_results` (index path) | 782.930 ms | 770.029 ms | -1.6% |
| `search_text_100k_worst_first_results` (walker) | 671.124 ms | 485.909 ms | -27.6% |
| `search_text_100k_first_results` | 0.815 ms | 0.809 ms | -0.7% |
| `search_text_100k_full` | 3556.285 ms | 1362.482 ms | -61.7% |
| `search_text_100k_full_regex` | 1625.363 ms | 2799.029 ms | +72.2% |
| `search_structural_10k_full` | 262.067 ms | 226.090 ms | -13.7% |
| `search_structural_10k_first_results` | 0.969 ms | 0.902 ms | -6.9% |
| `palette_10k_entries` | 0.244 ms | 0.218 ms | -10.7% |
| `cancel_latency_100mb_single_line` | 1.156 ms | 1.170 ms | +1.2% |

Verdict: worst-index unchanged within noise; ±70% walker swings at load ~10 confirm no attribution possible for this 1-spelling-check change (canonicalize is once per enumeration; per-symlink canonicalize is file-name gated).

## Fuzz re-run (W13 failing category only: symlink/hidden walker/index/structural)

Scratch release harness (deleted after): deterministic matrix 9 root kinds × follow false/true × exact/`spacer/../` spelling (walker vs FakeIndex listing the root, workers 1) + structural symlink-root/dir slices; randomized trees (hidden/filelink/dirlink/hiddenlink/broken toggles) × root kind × follow × spelling × workers 1/2/4 until 185 s. Smoke run found the dir-root spelling divergence (215 failures / 3,932 cases, all Dir spelling=1), fixed by `listing_root_spelling`, then: **41,859 cases / 0 failures, 14,475 iterations, 185 s** (matrix 42/0). IgnoreIndex notes (expected, out of search scope): dir follow=true walker 8 vs index 5 (dirlink descendants, W11 N4); filelink root on a tree-opened IgnoreIndex returned 6 (workspace-wide listing is not scoped to a file root by the index path — pre-existing caller/index choice), and an IgnoreIndex opened at a file root enumerates nothing for it (`crates/scode-index/src/ignore_engine.rs:186` rel-empty skip).

## Verify (all pass)

`cargo fmt -p scode-search` + `--check` OK; `cargo test -p scode-search` 85 passed (11+5+1+23+30+9+6), `--ignored` 0 exist; `cargo clippy -p scode-search --all-targets -- -D warnings` clean; `RUSTDOCFLAGS="-D warnings" cargo doc -p scode-search --no-deps` clean; `cargo bench -p scode-search` before/after above; `cargo test --workspace --no-fail-fast` 561 passed / 0 failed / 4 ignored. Dependency direction unchanged: `cargo tree -p scode-search -e normal --depth 1` = ast-grep-core, ast-grep-language, grep-regex, grep-searcher, ignore, memchr, regex, scode-doc, scode-index, scode-proto, scode-syntax, serde, serde-saphyr (no nsh/tokio/lsp-types/nucleo). `#![forbid(unsafe_code)]`/`deny(missing_docs)` intact; no public API change, no new panics.

## For the owner

1. PRD 090 §5 (explicit-root index wording): add "Index-supplied enumeration applies the same explicit-root exception as the walker: a symlink file passed as the search root is searched even when `follow_symlinks` is false, including canonical-spelling variants; enumeration of a file root by `scode-index` itself remains a scode-index concern."
2. `specs/tla/README.md:21`: replace "all four configs green … in all four specs" with "all five configs green … in all five specs".
3. `specs/tla/SearchCancel.tla` traceability: add "Prefilter chunk threads (`prefilter_dispatch`) are modeled only through the bounded `Producer::send` window and stop flag they feed; they emit no results and add no cancel-generation states."
4. Pool latent (proposed, not implemented): wrap the worker `work()` call in `catch_unwind`; on panic `record_error(E_INTERNAL)` and send an empty `FileResult` for that seq (mirroring the `Err` branch) so the dispatcher total is met; add a `pool.rs` unit test whose work closure panics (pre-fix it hangs, proven with a timeout run).
5. `scode-index` file-root enumeration (`ignore_engine.rs:186`): accept a file root as a single entry instead of skipping rel-empty roots, or document that file roots must be searched via the walker.

## Disagreements / notes

- Generalized the canonical fallback from the file-root symlink branch to dir-root spelling (fuzz-found policy bypass above); the reviewer sketch alone would have left it.
- Deferred the ranked-#5 pool hardening and #3/#4 optimizations despite the review listing them: brief rule 3 restricts search optimizations to L1, and none has a public reproducer.
- Brief worktree/branch (`scode-wt-w8-fix-search`, `opt/w14-fix-search` off 7be8f52) was absent/different in this environment; worked on the session branch above, whose HEAD contains all three W13 reviews.