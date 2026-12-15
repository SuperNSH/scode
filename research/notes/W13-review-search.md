# W13-review — re-check scode-search after the W12 fix wave

| Status | Done — **PASS** (0 critical / 0 high / 0 medium / 1 low; carried PARTIAL: M5, L7) |
| Owner | W13 agent |
| Last updated | 2026-12-15 |
| Depends on | `research/notes/W11-review-search.md`, `research/notes/W12-fix-search.md`, `research/briefs/W13-review-search.md`, `research/notes/W3-review.md` (standard), PRD 090 §5, 050 §6, 100 §2, 120 §3, `specs/tla/SearchCancel.tla` |

Method: read all `crates/scode-search` src/tests/benches + `SearchCancel.tla` + W11/W12 reports; suites 5× `--test-threads=32` all green; scratch fuzz (release, `$HOME/cache/w11-search`, deleted after) 333 s (below); TLC + mutations; Divan rerun @ load 5.0–7.8. Read-only on code; only this report written. Brief's `scode-wt-w11-search` worktree was absent — executed in session worktree `scode-wt-w13-search` @ `ac3d103` (includes W12 merges); scratch/target per brief env.

## Claims re-verified
| Claim | Verdict | Evidence |
|---|---|---|
| 79 crate tests, clippy clean, workspace 542 | VERIFIED | `cargo test -p scode-search` 11+5+1+23+30+9=79, `--ignored` 0 tests, clippy `-D warnings` clean; `cargo test --workspace --no-fail-fast` 542 passed / 0 failed / 3 ignored |
| TLC all five green; SearchCancel 126/28 | VERIFIED | `run.sh` exit 0 (SearchCancel 126 generated / 28 distinct); own mutations killed: Work-guard→`InflightBounded`, Enqueue-guard→`QueueBounded`, Ack-guards→`NoWorkerAfterCancelAck`, Cancel-clear→`NoEmitAfterCancel` |
| Dependency direction unchanged (no nsh/tokio/lsp-types/nucleo) | VERIFIED | `cargo tree -p scode-search -e normal --depth 1` identical to W12 list; `git log 2c82cb7..HEAD -- crates/scode-search specs/tla/SearchCancel.tla` empty (no crate/spec changes since W12) |

## W11 fix verification (W12: N1–N5 CLOSED, M5/L7 PARTIAL)
| Finding | Verdict | Evidence |
|---|---|---|
| N1 smart-case regex spans (MED) | VERIFIED | `text.rs:139-145` resolved via `smart_case_insensitive_regex` `text.rs:233` (SmartScan `text.rs:261-639`, depth cap 250), span regex uses it `text.rs:1059`; tests `w12_regressions.rs:82,110,132` assert concrete rg/AstAnalysis spans + 22-case table (not tautological); fuzz smart-regex 4,234 cases span_fail=0 (W11: 758) |
| N2 `field:` fuel (MED) | VERIFIED | `structural.rs:745` `child_in_field_checked` charges per sibling; inside Neighbor/End `structural.rs:780,792`, has-field branches `structural.rs:807-855` charge per child; test `w12_regressions.rs:297` (2,000 lets, fuel 200k, pre Ok 3.93 s → post `E_UNSUPPORTED`); probes: neighbor reject 39–52 ms, end-field reject 1.3–1.5 s |
| N3 `any`-branch vars (LOW) | VERIFIED | must-defined intersection `structural.rs:613-626` (pattern/`all`/`inside`/`has` union retained); tests `w12_regressions.rs:184,205` reject fix/constraint-only-in-one-branch, `:221` positive controls (every-branch + pattern-defined) expand non-empty |
| N4 dirlink index miss (LOW) | VERIFIED* | docs-only as designed: `text.rs:21-28`, `TextQuery::follow_symlinks` `text.rs:104-107`, `search_text` `text.rs:997`, `structural.rs:284-287,:1135`; test `w12_regressions.rs:256` walker 4 vs index 2; matrix: IgnoreIndex follow=true = walker − dirlink descendants, `partial=false`. *Explicit-root doc sentence is wrong → L1 |
| N5 prefilter abort (LOW) | VERIFIED | `pool.rs:189` `Producer::is_stopped`; chunked `prefilter_dispatch` `text.rs:1303-1345` (per-file cancel+stop `text.rs:1332-1336`, call site `text.rs:1114-1120`, failed chunk → whole-chunk fallback, order preserved); tests `w12_regressions.rs:403` + `pool.rs:466`; fuzz: 250/250 prefilter panics faster than control, threads restored |
| M5 100k p50 worst-case (carried) | PARTIAL holds | No bigram/posting index added (crate unchanged); chunked dispatch cannot help needle-in-last-chunk fixture (`benches/search_bench.rs:70,308`); worst-index p50 493–562 ms @load 5–7.8 vs 400 ms budget (p95 528–918 ms < 1.5 s gate) — deferral to PRD-named index path stands |
| L7 language coverage (carried) | PARTIAL holds | Filter unified `structural.rs:1096` (`l7_*` passes); languages remain Rust+JSON only (`crates/scode-search/Cargo.toml:20` features; `support_lang_from_name(python)` = clean Err in probe) — enabling grammars is a dependency decision, deferral stands |

## Findings
### LOW (1)
L1 **Explicit symlink-file root not searched on index path.** `index_path_allowed` symlink branch `text.rs:843-845` returns `follow_symlinks && path.is_file()` with no root exception, unlike walker depth-0 `text.rs:1156-1162` (structural walker same pattern `structural.rs:1242-1245`); module doc claims the opposite (`text.rs:18-19`). Reproducer (symlink matrix, 21 cases): root=`filelink.txt`, `follow=false` → walker 1 match, FakeIndex listing `[root]` 0 matches (follow=true, explicit hidden-file/dir and dirlink-dir roots all pass). Structural shares `index_paths` (`structural.rs:1190`) — same code path, text probe only. Fix: root exception in the symlink branch (`path == root` ⇒ `path.is_file()`, canonicalize fallback for relative roots) + text/structural regression tests; IgnoreIndex file-root enumeration itself (root rel-empty skipped, `crates/scode-index/src/ignore_engine.rs:186`) belongs to scode-index — document or fix there.

## Fuzz (scratch release harness, 333 s wall; total 69,917,734 cases, 1 failure = L1)
| Category | Result |
|---|---|
| rg differential vs `rg --json` incl. first-submatch spans, workers 1/2/4 (literal incl. metachars, smart-case incl. classes/properties/escapes/`(?x)`/POSIX, whole-word literal+regex, CRLF, unicode) | 12,746 cases (literal 4,381; regex 8,365; smart-regex 4,234; whole-word 3,121; CRLF 3,939; invalid-both 109); **line_fail=0, span_fail=0, smart_span_fail=0** (W11 span category now 0) |
| Cancel vs no-cancel baseline (sorted-index prefix workers 1/2/4, sink-cancel incl. k=0, timer-cancel, hammer, sink-panic walker+prefilter joins) | 189,381 cases / 0; prefilter panics 250, no-benefit 0; thread count 1→1, fds 4→4 |
| Caps incl. 0 + dense files; non-UTF-8; binary | 64/0: caps 0…100000 × walker/index × w1/2/4 on 8,000-match corpus (report==sink, done-slice sums, cap0 zero sink calls), lossy ranges exact on 2 invalid-UTF-8 files, NUL skip+counter |
| Symlink/hidden walker/index/structural | 21 cases, 1 failure (L1); walker==FakeIndex all modes; IgnoreIndex = walker − dirlink descendants at follow=true (documented N4); explicit hidden/dirlink roots pass |
| ast-grep rules (stopBy neighbor/end, field, regex alias, unknown fields, fuel) | 80,256 checks / 8,914 corpora / 0: 9 known-count templates + 25 bad-YAML battery (unknown top/nested, bogus stopBy/field, top-level stopBy/field, regex+matches both, any/not-only vars) + language/JSON/fuel probes |
| Palette unicode | 69,635,243 item-checks / 1,392,383 queries + 20,000 single-item traps / 0 (oracle: ASCII queries ASCII-fold per documented contract `palette.rs:7-9`; non-ASCII queries per-char fold) |
| Panic battery + deep/TLC | 23/0 (invalid patterns/globs, ∩byte-boundary patterns, max_results/workers extremes); separate processes: regex/YAML nesting 100/1000/10000 → clean `E_PARSE`; `build_apply_plan` bogus ranges → clean Err; TLC mutations 4/4 killed |

## Benches (Divan rerun, release; W12-after → W13 p50 reps; budgets PRD 100 §2)
Load 5.0–7.8 with a concurrent `scode-app` bench vs W12 load ~4–5; no scode-search code changed since W12 (git-verified above), so >20% flags are load-attributed — rerun unloaded before any attribution (as in W11).
| Bench | W12 after | W13 | Verdict |
|---|---|---|---|
| 100k worst-index first (p50 400 ms / p95 1.5 s) | 398–430 ms (med 414) | p50 493–562 ms, p95 528–918 ms | FLAG +21% vs med (load); M5 PARTIAL stands |
| 100k worst walker first | 211–274 ms | p50 342–489 ms, p95 ≤1,047 ms | FLAG load (p95 < 1.5 s) |
| 100k full literal | 899–1000 ms | 1,135–1,292 ms | FLAG load |
| 100k full regex | 888–1015 ms | 1,242–1,505 ms | FLAG load |
| structural 10k full / first | 155–180 ms / 0.71–0.80 ms | p50 199–241 ms / 0.716–0.868 ms | full FLAG load; first PASS |
| palette 10k / cancel 100 MB | 0.197–0.211 ms / 1.10–1.24 ms | 0.196–0.208 ms / 1.11–1.19 ms | PASS / PASS (unchanged — corroborates load explanation) |

## Ranked remaining optimizations (estimates labelled)
1. M5 bigram/posting candidate dispatch for worst-index (measured p50s above; est. only — PRD-named path, the one remaining budget-edge item).
2. L1 explicit-root fix (trivial, correctness; est. minutes + tests).
3. Replace hand SmartScan (`text.rs:261-639`) with `regex-syntax` AST analysis (exact upstream mirror, deletes drift risk; est. µs/query at ≤4,096-byte patterns).
4. End-`field:` fuel efficiency — early-exit `child_in_field_checked` past target / charge pattern-match visits (measured end-field reject 1.3–1.5 s vs neighbor 39–52 ms; est. fix effect).
5. Pool worker-panic hardening (owner note below; est. small).

## Owner notes
- PRD: W12's proposed amendments (090 smart-case = grep-regex `AstAnalysis`; 050 `field:` fuel charging; 090 dirlink limitation) remain accurate; add explicit-root index wording per L1 (search-layer indexes that list the root; IgnoreIndex file-root enumeration belongs to scode-index).
- Spec traceability: prefilter chunk threads (`text.rs:1303`) are not modeled in `SearchCancel.tla` — queue bound still enforced by `Producer::send` (`pool.rs:142-155`), no invariant impact found; also `specs/tla/README.md:21` says "four configs" but the tree has five (stale count).
- Latent (not counted, no public reproducer): pool catches emit/produce panics (`pool.rs:272,348`) but a worker panic at `pool.rs:311` would strand the dispatcher (`received >= total` never met, `pool.rs:374`, even after cancel); `catch_unwind`→`record_error` hardening suggested. Extensive fuzz/panic probes found no public trigger.
- Info: structural per-file read is `fs::read` after metadata check (`structural.rs:1321-1327`) vs text `read_capped` — transient only under race/special-file swap, no reproducer. Walker cross-worker order is nondeterministic by design (prefix property tested on sorted index path; walker w=1 determinism verified). Scratch `$HOME/cache/w11-search{,-target}` deleted after this review; bench fixtures under `$HOME/cache/w6-search-fixtures` are the bench harness's own and remain.