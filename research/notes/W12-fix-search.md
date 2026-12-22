# W12-fix — close the W11 review findings for scode-search

| Status | Done — 5 CLOSED (N1–N5), 2 carried PARTIAL (M5, L7), 0 deferred |
| Owner | W12 agent |
| Last updated | 2026-12-14 |
| Depends on | `research/notes/W11-review-search.md` (read in full), `research/briefs/W12-fix-search.md`, PRD 090 §5, 050 §6, 100 §2 |

Method: baseline 70 crate tests green + bench-before; regression tests written first (pre-fix run: 7 FAILED), then re-proven after the fix by `git stash push -- crates/scode-search/src` keeping `tests/w12_regressions.rs`, run (same 7 FAILED, texts below), `git stash pop`. Only `crates/scode-search/src/{text,structural,pool}.rs` + the new test file changed; no new dependencies, `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` kept, no new panics.

## Findings

| # | Sev | Status | Fix (file:line) | Regression test + pre-fix failing assertion |
|---|---|---|---|---|
| N1 | MEDIUM | CLOSED | `text.rs:139` `case_insensitive_resolved` + `text.rs:233` AST-equivalent literal scan for regexes (literal nodes, class-range endpoints and decoded escapes count; `\p{..}`, classes, group names/flags do not); literals keep the char scan. Span regex uses the resolved mode | `n1_smart_case_regex_spans_uppercase_only_in_property_class` pre: `a\p{Lu} must resolve insensitive`; `n1_smart_case_regex_spans_escaped_uppercase_literal` pre: `\x41bc must resolve sensitive`; `n1_case_insensitive_resolved_matches_grep_ast_analysis` pre: `pattern "" left:true right:false` |
| N2 | MEDIUM | CLOSED | `structural.rs:745` `child_in_field_checked` (manual tree-sitter cursor scan, `fuel.charge()?` per sibling) used by `eval_inside` Neighbor/End (`structural.rs:768`) and `eval_has` field branches (`structural.rs:807`, cursor in lockstep with `children()`) | `n2_field_sibling_scans_charged_to_fuel` (2,000 lets, `inside`+`field: body`, fuel=200,000) pre: `field: sibling scans must be charged to fuel: SearchReport{...elapsed: 3.93s}` (Ok); post: `E_UNSUPPORTED` |
| N3 | LOW | CLOSED | `structural.rs:613` must-defined analysis: `any` contributes the intersection of branch defined-vars (union retained for pattern/`all`/`inside`/`has`) | `n3_any_branch_only_fix_var_rejected` pre: `fix var defined in only one any branch must be rejected: ()`; constraint twin pre: `constraint var defined in only one any branch must be rejected: ()`; positive control passed pre+post |
| N4 | LOW | CLOSED | Documentation only (review sketch; enumeration fix belongs to scode-index): `text.rs:21` module doc + `search_text`/`TextQuery::follow_symlinks` docs; `structural.rs` qualification on `StructuralQuery::follow_symlinks` + `search_structural` docs | `n4_index_follow_symlinks_misses_dirlink_descendants_documented` pins walker=4 vs index=2 under `follow_symlinks=true`; passed pre+post (behaviour intentionally unchanged, docs were absent) |
| N5 | LOW | CLOSED | `pool.rs:189` `Producer::is_stopped`; `text.rs:1303` `prefilter_dispatch` sends candidates per completed chunk and chunk threads check cancel+stop per file | `n5_prefilter_scan_aborts_when_sink_panics` pre: `sink-panic cleanup must abort the prefilter scan: panic=331.84ms control=388.59ms`; post: `panic*2 < control` (3/3 local runs) |
| M5 (carried) | — | PARTIAL | Holds: no bigram/posting index added (PRD-named path, beyond minimal scope); chunked dispatch cannot help the needle-in-last-chunk worst case and did not change its wall time materially (bench below) | No new test; existing `m5_prefilter_preserves_matches_large_index` + bench. No pre-fix failure claimed |
| L7 (carried) | — | PARTIAL | Holds: filter unification from W10 stands; languages remain Rust+JSON only because other ast-grep-language grammars are not enabled features of this crate — an explicit dependency decision, not a search fix | No new test; existing `l7_walker_uses_registry_extension_case` |

## Benches (Divan, release; p50 ranges across reps; fixtures warm, load ~4–5 on 6 cores both runs)

| Bench | Before | After | Verdict |
|---|---|---|---|
| 100k worst-index first (budget p50 400 ms) | 448–545 ms (median 511) | 398–430 ms (median 414) | At budget edge; M5 PARTIAL stands |
| 100k worst walker first | 419–785 ms | 211–274 ms | Within load/cache noise |
| 100k full literal (report only) | 1133–1821 ms | 899–1000 ms | No regression |
| 100k full regex (report only) | 1024–1373 ms | 888–1015 ms | No regression |
| structural 10k full / first | 228–268 ms / 0.70–1.23 ms | 155–180 ms / 0.71–0.80 ms | No regression |
| palette 10k / cancel 100 MB | 0.203–0.215 ms / 1.06–1.12 ms | 0.197–0.211 ms / 1.10–1.24 ms | PASS / PASS |

No bench regressed >20%. Gains are not claimed as optimisation wins (same-host rerun variance, warm page cache); the top functional optimisation is chunked prefilter dispatch (early-chunk candidates dispatch and stop/cancel abort remaining chunk scans), which the worst-case fixture (needle in the last file) does not exercise.

## Fuzz re-run

Scratch release crate under `$HOME/cache/w12-search/fuzz` (deleted after): rg differential (line sets + first-submatch spans vs `rg --json`, workers 1/2/4; literal incl. metachars, smart/sensitive/insensitive, whole-word literal+regex, CRLF, unicode) for a 190 s loop — **30,395 cases, 11,877 smart-regex, 0 line failures, 0 span failures** (W11: 15,539 cases/150 s, 758 span failures, all regex+Smart). A 20 s smoke first caught one generator bug (pattern `[\b]` is invalid in Rust regex); removed before the full run.

## Verify

- `cargo fmt -p scode-search && cargo fmt -p scode-search -- --check` OK; `cargo test -p scode-search` 79 passed (70 pre-existing + 9 new), `-- --ignored` 0 tests present.
- `cargo clippy -p scode-search --all-targets -- -D warnings` clean; `RUSTDOCFLAGS="-D warnings" cargo doc -p scode-search --no-deps` clean.
- `cargo bench -p scode-search` before/after above (exit 0 both); `cargo test --workspace --no-fail-fast` 523 passed / 0 failed / 3 ignored.
- Dependency direction unchanged — `cargo tree -p scode-search -e normal --depth 1`: `ast-grep-core, ast-grep-language, grep-regex, grep-searcher, ignore, memchr, regex, scode-doc, scode-index, scode-proto, scode-syntax, serde, serde-saphyr` (no nsh/tokio/lsp-types/nucleo).

## For the owner

- PRD 090 §5, add: "Smart case has grep-regex `AstAnalysis` semantics: case-insensitive iff the pattern contains a literal AST node and no uppercase literal AST node (uppercase inside `\p{Lu}`, classes, or class escapes does not count; decoded literal escapes such as `\x41` do); span finding uses the resolved mode identically to line matching."
- PRD 050 §6, add: "`field:` edge resolution charges one fuel unit per sibling visited while scanning a parent's children for the field child (inside Neighbor/End and has-field scans alike); exhaustion aborts with `E_UNSUPPORTED` as for other charges."
- PRD 090 §5, add: "With `follow_symlinks=true` on the index path, files under directory symlinks are missed until scode-index enumerates them; search documents this limitation (the `partial` flag is not set for this alone)." W10's proposed amendments (090 §5 index/partial/binary, 100 §2 worst fixture, 050 §6 packs, 120 traceability) remain accurate unchanged.

## Disagreements / notes

- N5: the sketched stop-flag alone is unreachable in the old shape (nothing dispatches until the full scan ends, so no sink panic can fire during it); chunked dispatch makes the flag effective. Completed-scan results are unchanged: order preserved, failed chunk falls back to whole-chunk dispatch.
- N2: the End-form probe took 104 s pre-fix at 2,000 lets, confounded by per-candidate `fn`-pattern matching over the huge body; the regression test uses the reviewer's Neighbor form, isolating the field scan. Charging is applied to both `inside` forms and both `has`-field branches.
- N1: empty regex now resolves sensitive (`any_literal=false`, matching `AstAnalysis`); empty patterns stay `E_PARSE` via `validate`, so search behaviour is unaffected.