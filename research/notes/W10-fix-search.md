# W10-fix — close W9 review findings for scode-search

| Status | Done — 14 CLOSED, 2 PARTIAL, 0 DEFERRED (0C/2H/6M/8L reviewed) |
| Owner | W10 agent |
| Last updated | 2026-12-14 |
| Depends on | research/notes/W9-review-search.md, research/briefs/W10-fix-search.md, specs/tla/SearchCancel.tla |

Pre-fix proof method: phase-1 tests were added first and run on pre-fix src (assertion texts below); new-field tests were run with `git stash push -- crates/scode-search/src` (compile errors quoted); M1 was run in a `git archive HEAD` prefix tree with only the new pool unit test appended. Bench load note: 6 cores shared with concurrent W10 agents (load ~1-8 during runs); before/after taken at the lowest-load windows and flagged where load-bound.

| # | Sev | Status | Fix (file:line) | Regression test + failing assertion on pre-fix code |
|---|---|---|---|---|
| H1 | HIGH | CLOSED | Span regex mirrors grep matcher (whole-word word-half, escaped literals, LF-stripped/CR-kept line) + lossy monotonic Utf16Mapper; `fixed_strings(true)` for literals (text.rs:154,780,962) | `h1_regex_whole_word_span_matches_rg` col `left:1 right:8`; `h1_crlf_regex_span_includes_cr` `(0,0) vs (0,4)`; `h1_non_utf8_absolute_ranges...` `(5,11) vs (15,21)`; `h1_literal_metachars_are_fixed_strings` pre: E_PARSE `(?:fn helper()` unclosed group (found by re-fuzz) |
| H2 | HIGH | CLOSED | Per-file cap+1 worker stop + global emitted atomic + Utf16Mapper cursor (text.rs:780,898,962) | `h2_cap_bounds_per_file_work_and_done_slice` done_lens `left:[5000] right:[3]` |
| M1 | MEDIUM | CLOSED | catch_unwind at dispatcher, request_stop+drain+join producer/workers, resume_unwind; producer always closes window (pool.rs:225,262,338) | `pool::tests::sink_panic_joins_all_pool_threads` pre (prefix tree): `pool threads leaked: baseline=2 min_after=5` |
| M2 | MEDIUM | CLOSED | One symlink policy: walker requires follow_symlinks (depth-0 explicit file exempt, like rg), StructuralQuery.follow_symlinks added, index filter same (text.rs:386; structural.rs:283) | `m2_text_walker_skips_file_symlinks_by_default` `left:3 right:1`; `m2_index_path_skips_file_symlinks_by_default` `left:2 right:1`; `m2_structural_index_skips_symlink_files` `left:2 right:1`; follow-opt-in test pre: E0560 no field `follow_symlinks` |
| M3 | MEDIUM | CLOSED | Relation semantics: StopBy neighbor(default)/end + field edge restriction + `regex` alias + deny_unknown_fields (structural.rs:145,495,725,807) | `m3_stopby_neighbor_default_inside/has` `left:1 right:0`; `m3_regex_alias_filters_node_text` `left:2 right:1`; `m3_unknown_yaml_fields_rejected` pre Ok(RuleSpec); `m3_field_relation_restricts_edge` `left:1 right:0`; `m3_stopby_rule_object...` pre Ok |
| M4 | MEDIUM | CLOSED | Fuel charges every eval entry/pattern/kind attempt + every ancestor/descendant visit; cancel on same counter (structural.rs:703,807) | `m4_fuel_counts_relational_has` fuel=20_000 pre: `expect_err got Ok(...elapsed 7.9s)`, post E_UNSUPPORTED |
| M5 | MEDIUM | PARTIAL | Index-path candidate prefilter (parallel byte-containment, literal-sensitive only, >=1024 paths) + parallel policy filter + worst-case bench fixture (text.rs:430,850; benches/search_bench.rs:280,308) | Bench is the evidence (below); `m5_prefilter_preserves_matches_large_index` passes pre+post (correctness). Index p50 1002ms -> ~401-433ms: implemented fix lands at budget edge under load, not closed |
| M6 | MEDIUM | CLOSED | index_paths returns partial (!complete/capped/enumeration<stats.files) -> SearchReport.partial; hidden components skipped like walker (text.rs:386,430; lib.rs:78) | `m6_index_path_skips_hidden_files_like_walker` `left:3 right:1`; `m6_partial_flag_surfaces_incomplete_index` pre: E0609 no field `partial` |
| L1 | LOW | CLOSED | Loser spins until generation != 0 before returning (cancel.rs:66) | `l1_concurrent_cancel_all_return_generation_one` did not reproduce pre in-circuit (race window ~ns; W9 probe 1/4800) — fix is by-construction |
| L2 | LOW | CLOSED | No sink calls after=false; cap passes only emitted prefix; no on_file when cap already reached with items pending (text.rs:506; structural.rs:984) | `l2_sink_false_suppresses_on_file_done` `left:1 right:0` done_calls; structural twin same |
| L3 | LOW | CLOSED | TLA: inflight is a Seq multiset (Len<=Workers load-bearing), Start deleted (single-use token); acknowledge pub(crate) (SearchCancel.tla; cancel.rs:84) | TLC: baseline 126/28 green; mutations now killed: `Error: Invariant InflightBounded/QueueBounded/NoEmitAfterCancel is violated.` (pre-fix InflightBounded mutation stayed green per W9) |
| L4 | LOW | CLOSED | Char-path scoring for non-ASCII queries; ASCII queries keep byte path (UTF-8 ASCII-byte property); unicode proptest (palette.rs:89,120) | `l4_palette_non_ascii_chars` pre hits=[(0,3.98)] for \u{e9} vs \u{00ed}\u{00a9} |
| L5 | LOW | CLOSED | max_results==0 defined up front in both engines: truncated empty report, no sink calls (text.rs:585; structural.rs:1104) | `l5_max_results_zero_text` pre truncated=false (no-match corpus); `l5_max_results_zero_structural` pre sink.files=[a.rs] |
| L6 | LOW | CLOSED | not-subtree vars excluded from defined_vars for constraints/fix (structural.rs:495) | `l6_not_only_vars_rejected...` pre: `expect_err got Ok(())` from validate |
| L7 | LOW | PARTIAL | Walker+index share LangFileFilter (ast-grep OR registry case-insensitive ext/exact filenames) (structural.rs:1025); widening languages deferred: blocked on scode-languages packs (rust+json only, other crate) | `l7_walker_uses_registry_extension_case` (.RS) `left:1 right:2` |
| L8 | LOW | CLOSED | Docs corrected to any-NUL skip + SearchReport.binary_skipped counter (text.rs:924; lib.rs:81) | `l8_binary_skipped_counter` pre: E0609 no field `binary_skipped`; behavior probe: late-NUL file yields 0 matches pre+post |

## Optimizations (W9 ranked 1-3 + fix-local), Divan release, internal percentiles
| Bench | Before | After | Note |
|---|---|---|---|
| 100k worst-index first | p50 1002.7ms p95 1164.9ms | p50 401-413ms p95 427-482ms | -60% (prefilter+parallel filter); p50 budget 400ms marginal under load 5 |
| 100k worst walker first | p50 179.9ms | p50 228-331ms p95<=1482ms | PASS both; parallel-walk order makes needle placement nondeterministic |
| 100k full literal | p50 845ms best (reps to 2.15s) | p50 849-903ms | same within load; cap+cursor target dense-file case (next row) |
| cap probe (reviewer) max=3, 200k-match file | 3.69s, 200k buffered | worker stops at cap+1 (ms class; committed test asserts done slice) | H2 fix; no bench fn added |
| 100k full regex | p50 1.51-3.47s | p50 888-913ms | load differed; direction favourable |
| structural 10k full | p50 183-205ms | p50 141-155ms | no regression from fuel/mapper (earlier 3x reading was load 8) |
| palette 10k | p50 0.189-0.192ms p95 0.23ms | p50 0.204-0.217ms p95 ~0.25ms (load 4.5) | <=15% under load, ASCII fast path preserved; budget 16ms PASS |
| cancel 100MB | p50 ~1.1ms p95 <=5.3ms | p50 1.12-1.20ms p95 <=1.27ms | PASS |

## Fuzz re-run (scratch crate under $HOME/cache/w10-search, deleted after; release)
- rg differential + first-submatch spans vs rg --json, 180s seed 424242: 26,687 cases, 0 failures (line sets AND column/absolute spans; literal/regex/whole-word/smart/glob, unicode/CRLF, workers 1/2/4). First run exposed the literal-metachar bug above; fixed and re-ran clean.
- Cancel, 180s seed 777: 149,380 iterations, 0 failures — emitted sequence always a prefix of the w=1 baseline, report==sink count, self-cancel after=0, external join <=200ms. External in-flight deliveries observing the flipped token at sink entry: 1,982 single races (after<=1 by construction; see disagreements).
- Structural known-count, 180s seed 999: 15,583 corpora (~124k pattern/relation checks incl. stopBy neighbor/end, field, fuel), 0 failures.
- Mitigations: seed-424242 first rgspan run (pre-metachar-fix) 27,952 cases 0 failures with paren-literal cases skipped as E_PARSE.

## Verify
cargo fmt --check OK; clippy -D warnings clean; RUSTDOCFLAGS=-D warnings doc clean; cargo test -p scode-search 70 passed (11 unit+5 cancel+1 rg-parity+23 structural+30 text); --ignored 0 tests; cargo test --workspace --no-fail-fast 471 passed 0 failed. TLC SearchCancel 126/28 green + 3 mutations killed (above). Dependency direction: `cargo tree -p scode-search -e normal --prefix none|awk '{print $1}'|sort -u|grep -xE 'nsh|tokio|lsp-types|nucleo'` -> (none); depth-1 = ast-grep-core/language, grep-regex/searcher, ignore, memchr, regex, scode-doc/index/proto/syntax, serde, serde-saphyr (unchanged). #![forbid(unsafe_code)] + deny(missing_docs) kept.

## For the owner (exact proposed amendments; no docs/ or PRD files changed)
- PRD 090 \u00a75 add: "Index-supplied enumeration applies the walker policy: hidden components are skipped and symlink components are not followed unless follow_symlinks is set (an explicitly-passed symlink file root is searched). Incomplete/capped index enumeration is flagged SearchReport.partial instead of silently truncated."
- PRD 100 \u00a72 add worst-case fixture definition: "First-results budgets are measured with the needle in the last file of 100k (benches bench-100k-worst), on both walker and index paths; the needle-dense fixture alone does not bound p50."
- PRD 090 \u00a75 binary line replace "NUL bytes" with: "files containing a NUL byte anywhere are skipped and counted (binary_skipped)".
- PRD 050 \u00a76/\u00a710.4 note until packs land in scode-languages: "Structural search resolves Rust+JSON only; other languages fail cleanly with E_UNSUPPORTED (no registry LanguageId exists for them yet)."
- Spec traceability (PRD 120): SearchCancel Start action removed — token is single-use; acknowledge() is crate-private. No README traceability row referenced Start, so only specs/tla/README.md counts changed (126/28, done in-scope).

## Disagreements / judgement calls
- M1: the reviewer's first-match panic did not leak in our walker/index reproductions (producer escapes via channel-close when blocked in tx.send); the leak needs the producer blocked in the window wait, constructed deterministically in the pool unit test (slow seq0). Fix covers all panic points regardless.
- M5: a bigram prefilter over a path-only index cannot beat the enumeration+IO floor (~110ms enum + ~190ms scan at 100k); we implemented the PRD fallback (exact-containment candidate scan) and parallelised policy filtering, landing at the p50 edge under load — marked PARTIAL rather than claiming budget closure.
- Cancel fuzz: "0 emissions after cancel" cannot be absolute for a concurrent external cancel observed inside a sink that was already entered (decision linearizes at the dispatcher's generation check, before cancel). We assert the substantive form: prefix property + report==sink + deterministic self-cancel after=0.
- Ranked opt-1 parenthetical (streaming matches out of search_one_file) not implemented: per-file cap+1 + global atomic collapses the measured 3.69s case without redesigning the ordered pool/on_file_done contract.
