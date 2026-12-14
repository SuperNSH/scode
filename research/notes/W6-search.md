# W6-search — report

| | |
|---|---|
| Status | DONE (pending root-member integration, below) — `opt/w6-search`, not pushed |
| Owner | W6 agent |
| Last updated | 2026-12-14 |
| Depends on | PRD 090 §5, 050 §6/§10.4/§10.6, 010 F-03/F-60/F-62, 100 §2/§4.8, 120 §3–§4; `research/rust-search-audit.md` §1–§3, §6 |

## Files
- `crates/scode-search/Cargo.toml` (standalone-workspace shim, see Open questions), `src/{lib,cancel,text,structural,palette,pool}.rs`, `benches/search_bench.rs`, `tests/{text_search,structural_search,cancel_props,rg_parity}.rs`, `tests/fixtures/canonical.{rs,json}`.
- `specs/tla/SearchCancel.{tla,cfg}` + 2 rows in `specs/tla/README.md`. No other paths touched.

## API summary
- `CancelToken` (`cancel.rs`): `new/cancel/is_cancelled/generation/is_current/child/acknowledge`; generation bumps once on first cancel, checks never allocate.
- `text.rs`: `TextQuery{pattern,case:Smart|Sensitive|Insensitive,whole_word,is_regex,include,exclude,max_results=10_000,follow_symlinks}` + `validate()->E_PARSE`; `search_text(index:Option<&dyn FileIndex>,root,q,sink,cancel,workers)->SearchReport{files,matches,truncated,cancelled,elapsed}`; `MatchSink{on_file,on_match,on_file_done,truncated}`; `FileMatch{path,line:u32(0-based),column_utf16,range:TextRange=Utf16Range absolute,line_text:Box<str>}` (1 per matching line). Walker=`ignore` parallel (git/global/hidden on, `parents(false)`, `require_git(false)`), globs via `ignore::overrides` (exclude appended after include, last-match wins); index supplied => enumerated `search_paths("",MAX_ENTRIES)` paths, no walk. `SearcherBuilder` `MmapChoice::never()`, >5 MiB/NUL-in-8KiB skip, literal via `build_literals`, smart-case via grep-regex. Ordered pool (`pool.rs`): producer window 512 files, std workers, calling-thread dispatcher emits in dispatch order, per-match `DropStale` check, unconditional joins.
- `structural.rs`: `LangId=LanguageId` + `support_lang_for/from_name`; `StructuralQuery{language,pattern,rule,fix,opt_in_large,max_results,fuel_nodes=2_000_000}`; `RuleSpec` (serde-saphyr YAML: pattern/kind/inside/has/not/all/any/matches/constraints/fix) compiled to `Pattern`/`KindMatcher`/`regex` (ast-grep-core 0.51.4 has **no `Rule` type** — verified in registry source; composition is by hand, documented in module). `search_structural(index,root,registry,q,sink,cancel,workers)` (registry param because `LanguageId` is interned); fuel pre-count+attempts => `E_UNSUPPORTED "rule too expensive"`, cancel every 2048 nodes, >2 MiB skip unless opted in; `fix_preview` fragment + `build_apply_plan()->ApplyPlan{fixed_text,utf16_edits,byte_edits}` via `diff_strs` (never writes).
- `palette.rs`: `PaletteMatcher::new(&[&str])`, `match_query(q,limit)->Vec<(usize,f32)>` — original memchr subsequence scorer. `scode-index`'s scorer is `pub(crate)` there (verified), so not reused; nucleo deferred (M2). `lib.rs`: `SearchReport`, `SearchEvent`, `TextRange` alias.

## Dependency direction
- `cargo tree -p scode-search -e normal --prefix none|awk '{print $1}'|sort -u` contains **none of nsh/tokio/lsp-types/nucleo** (0 each). `memmap2`/`globset` appear only transitively (`grep-searcher`/`ignore`); direct deps (depth 1) are exactly ast-grep-core/language, grep-regex/searcher, ignore, memchr, regex, scode-{doc,index,proto,syntax}, serde, serde-saphyr. Direct `serde` added for the `Deserialize` derive (root pin) — brief listed only serde-saphyr.

## TLA + tests
- TLC (run.sh, all 5 green): `SearchCancel` **112 generated / 31 distinct** (MaxQueue=2, Workers=2, MaxGen=2); invariants `NoEmitAfterCancel, QueueBounded, InflightBounded, NoWorkerAfterCancelAck, TypeOK`.
- Mutation (copy in `$HOME/cache/w6-search-tla-mut`, `Emit` ignoring generation): `Error: Invariant NoEmitAfterCancel is violated.` (not committed).
- Tests **39 passed**: 9 unit + 15 text + 10 structural + 4 cancel (incl. proptest `cancel_props`, `stale_results_dropped`) + 1 rg-parity. `fmt/check`, `clippy -D warnings`, `RUSTDOCFLAGS=-D warnings cargo doc`, `bench --no-run` all clean (via `--manifest-path`, see below).

## Benches (release, fixtures under `$HOME/cache/w6-search-fixtures`; divan internal percentiles)
| Bench | Fixture | Measured | Budget | Verdict |
|---|---|---|---|---|
| `search_text_100k_first_results` | 100k files ~1KiB | p50 1.03 ms, p95 2.75 ms (n=7) | p50<=400ms, p95<=1.5s | PASS (see miss note) |
| `search_text_100k_full` | same, literal `fn main` | p50 0.96 s, files=100000 matches=10000 | report | — |
| `search_text_100k_full_regex` | same, `fn\s+\w+\(` | p50 0.98 s | report | — |
| `search_structural_10k_first_results` | 10k .rs, `fn $NAME($$$ARGS){$$$BODY}` | p50 0.78 ms, p95 2.21 ms | p95<=300ms | PASS |
| `search_structural_10k_full` | same | p50 161 ms, matches=10000 | <=8s | PASS |
| `palette_10k_entries` | 10k commands, 5 queries | p95 0.39 ms (worst printed) | <=16ms | PASS |
| `cancel_latency_100mb_single_line` | 100MB 1-line file | p50 1.11 ms, p95 5.44 ms | <=50ms, join<=200ms | PASS |

## rg parity (`rg --json` matched-line counts, exact)
| Query | many-small ours=rg | few-large ours=rg |
|---|---|---|
| literal `fn main` | 96 | 126 |
| case-insensitive `hello` | 96 | 126 |
| whole-word `cat` | 96 | 126 |
| regex `fn\s+\w+\(` | 96 | 126 |
| include `*.md` `needle` | 32 | 42 |

## Honest misses / deviations
- **100k first-results fixture is easy**: `fn main` sits in every 10th file incl. the first walked dir, so ~1 ms says little; the load-bearing numbers are full scans (~1 s). Bigram-prefilter fallback **not needed** (budgets pass) and not implemented.
- **100 MB cancel** is teardown latency: the file is skipped by the >5 MiB policy before scanning (bench waits for `on_file`, then cancels). Mid-scan evidence: cancel-at-1000 test latency 2.26 ms (debug), 0 emissions after cancel; per-match/per-2048-node token checks in code.
- ast-grep 0.51.4 quirks verified on the committed fixture: `fn $NAME($$$ARGS){$$$BODY}` matches only multi-statement bodies (2: main/uses; pub/unsafe variants match theirs), `async fn ...` shape matches 0, JSON object patterns match 0 (kind=`pair`+`matches` used instead). Canonical test asserts these verified counts.
- Regex match *spans* come from a second compile with the `regex` crate (`grep_matcher` is not re-exported by grep-searcher and is not a pinned direct dep); match *decisions* are grep-regex's. Literal spans are found exactly (memmem/char scan).
- UTF-16 ranges on non-UTF-8 files are lenient/clamped (lossy text); exact for valid UTF-8.
- TLA state space is small (112/31; `inflight` is a set of generations, collapsing same-gen workers) — mutation-verified for `NoEmitAfterCancel` only.

## Open questions (orchestrator)
- Root `Cargo.toml` is outside this brief's scope and does **not** list this crate in `members`, so brief-verbatim `cargo test -p scode-search` from root fails (`package ID specification did not match`). Shipped workaround: crate-local `[workspace]`+replicated pins and a seeded `crates/scode-search/Cargo.lock` (keeps notify =9.0.0-rc.8 so fff compiles; without it resolution picks notify 9.0.0 stable and fff-notify-debouncer-full fails). **Integration: add `"crates/scode-search"` to root members, delete the shim tables + nested `Cargo.lock`, commit regenerated root `Cargo.lock`.** All verification above ran with `--manifest-path crates/scode-search/Cargo.toml`; the two `unused workspace dependency` warnings (notify pins) disappear once the shim goes.
- `require_git(false)` chosen so `.gitignore` honours in non-git roots (parity test passes `--no-require-git` to rg); confirm product preference.
- ast-grep-language built with only rust+json features (compile time); other languages resolve to `E_UNSUPPORTED` until features are widened.

## Reviewer focus
- `pool.rs` deadlock-freedom (window reservation accounting, drain-on-stop, joins) and sink-panic behaviour (sinks must not panic; dispatcher unwind path is documented, not caught).
- Emit-time generation checks (per file in pool, per match in `EmitState`) vs TLA `DropStale`.
- Override precedence, `index_paths` enumeration semantics for a partial fff index, and the lenient UTF-16 fallback.