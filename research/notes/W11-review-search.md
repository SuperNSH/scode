# W11-review — re-check scode-search after the W10 fix wave

| Status | Done — **CHANGES NEEDED** (0 critical / 0 high / 2 medium / 3 low; carried PARTIAL: W9 M5, L7) |
| Owner | W11 agent |
| Last updated | 2026-12-14 |
| Depends on | `research/notes/W9-review-search.md`, `research/notes/W10-fix-search.md`, `research/briefs/W11-review-search.md`, PRD 090 §5, 050 §6, 100 §2, 120 §3, `specs/tla/SearchCancel.tla` |

Method: read all `crates/scode-search` src/tests/benches + `SearchCancel.tla`; `cargo test -p scode-search --no-fail-fast` 70 passed (11 unit + 5 cancel + 1 rg-parity + 23 structural + 30 text), `--ignored` 0 tests, clippy `-D warnings` clean, suites rerun 5× `--test-threads=32` all green, `cargo test --workspace --no-fail-fast` 514 passed / 0 failed / 3 ignored; TLC all five specs green + 4 mutations; scratch fuzz under `$HOME/cache/w11-search` (deleted after) 480 s total (below); Divan reruns at stated host load (6 cores, other tenants). Read-only on code; only this report written.

## Claims re-verified
| Claim | Verdict | Evidence |
|---|---|---|
| 70 tests, clippy clean, workspace 514, dependency direction (no nsh/tokio/lsp-types/nucleo) | VERIFIED | reruns above; `cargo tree -p scode-search -e normal` depth-1 unchanged (ast-grep-core/language, grep-regex/searcher, ignore, memchr, regex, scode-doc/index/proto/syntax, serde, serde-saphyr) |
| TLC SearchCancel 126 generated / 28 distinct, all five specs green | VERIFIED | `run.sh` exit 0; mutations killed: Work-guard→`InflightBounded`, Enqueue-guard→`QueueBounded`, Ack-guards→`NoWorkerAfterCancelAck`, Cancel-clear→`NoEmitAfterCancel` violated |
| Committed rg-parity (5 queries × 2 corpora) and W10 regression tests | VERIFIED (scoped) | rg_parity passes; assertions are concrete expected values (cols, lens, counts), not tautological; spans verified except N1 class below |

## W9 fix verification (W10 claims: 14 CLOSED, M5+L7 PARTIAL)
| Finding | Verdict | Evidence |
|---|---|---|
| H1 spans / non-UTF-8 (HIGH) | WEAK | W9 repros fixed: `text.rs:154` fixed_strings, span mirror `text.rs:606-618`, lossy `Utf16Mapper` `text.rs:780,819`; `h1_*` tests pass, non-UTF-8 probe 8/8. Residual smart-case span class → N1 |
| H2 cap + O(file) ranges (HIGH) | VERIFIED | per-file cap+1 stop `text.rs:984-989`, monotonic mapper; probe: cap=3 on 200k-match file 7 ms, `on_file_done` lens `[3]` (W9: 3.69 s, 200,000 buffered) |
| M1 sink-panic thread leak | VERIFIED | `pool.rs:262,338,385-411` catch_unwind→stop→drain→join→resume; unit `pool.rs:448`; probes join in 1 ms (walker, 600 files) / 18 ms (index+prefilter, 1500 files), thread count restored (delay caveat N5) |
| M2 symlink policy divergence | VERIFIED* | `text.rs:386,715`, `structural.rs:283,1176`; walker/index sets equal except dirlink descendants at follow=true → N4 |
| M3 ast-grep YAML semantics | VERIFIED | `structural.rs:145,191,226,495`; probe: neighbor/end + field counts exact, `regex:` alias filters, 10/10 bad-YAML batteries clean `E_PARSE` (unknown top/nested/`all`, bogus stopBy/field, top-level stopBy/field, both `regex:`+`matches:`) |
| M4 fuel vs relational scans | WEAK | charges `structural.rs:703,725-806` (deep absent-`has` fuel=100k rejected in 115 ms, was 2.3–3.5 s uncharged); `field:` sibling scans still uncharged → N2 |
| M5 100k p50 worst-case | PARTIAL (holds) | prefilter `text.rs:639,850` + worst-case bench fixture; rerun p50 427–441 ms vs 400 ms budget @load 2.9 — at the edge, not closed |
| M6 partial index flag + hidden | VERIFIED | `text.rs:370,445`, report field `lib.rs:78`; `m6_*` tests pass; follow=false walker==index file sets |
| L1 cancel() return race | VERIFIED | `cancel.rs:66-74` loser spin; hammer 300×8 threads×50 calls bad=0 (+ committed 400×16 test) |
| L2 sink-false / cap done-slice | VERIFIED | `text.rs:506`, `structural.rs:984` emit guards; `l2_*` tests pass; cap probe done receives emitted prefix only |
| L3 TLA InflightBounded/Start/ack | VERIFIED | inflight is a Seq multiset, no Start action; `cancel.rs:84` `pub(crate)` ack; 4/4 mutations killed (above) |
| L4 palette non-ASCII bytes | VERIFIED | char path `palette.rs:89-102`; corrected-oracle fuzz 3,926,606 cases / 0 (see Fuzz) |
| L5 max_results=0 | VERIFIED | `text.rs:585`, `structural.rs:1104`; probe: truncated-empty, zero sink calls, both engines |
| L6 not-only fix/constraint vars | WEAK | `not` vars excluded (`structural.rs:604-610`, `l6_*` passes); `any`-branch vars still expand empty → N3 |
| L7 language coverage/filter | PARTIAL (holds) | filter unified `structural.rs:1025,1031` (`l7_*` passes); still Rust+JSON only (features `crates/scode-search/Cargo.toml:20`), others clean `E_UNSUPPORTED` — deferral reason stands |
| L8 binary doc/counter | VERIFIED | any-NUL skip+count `text.rs:924-925`, `lib.rs:81`; `l8_*` files=3, binary_skipped=2 |

## Findings
### MEDIUM (2)
N1 **Regex smart-case spans diverge from grep-regex (`text.rs:121-126,612-618`).** `case_insensitive_resolved()` scans raw pattern chars for uppercase; grep-regex smart case (AstAnalysis) counts only uppercase in *literal* AST nodes and requires a literal. Uppercase only in escapes/classes (`a\p{Lu}`) → sensitive here, insensitive in grep/rg → span find fails → `(0,0)`; escaped uppercase (`\x41bc`) → insensitive here, sensitive in grep → wrong offset. Reproducer: file `AU\nau\nxaB\n`, regex `a\p{Lu}` Smart → ours `(0,0),(3,3)` vs rg `(0,2),(3,5)`; file `abc Abc\n`, regex `\x41bc` Smart → ours `0..3` vs rg `4..7`. Line decisions correct, spans wrong. Fix: resolve smart case via the same AST analysis (regex patterns: `any_literal && !any_uppercase` over literal AST nodes; literal queries: escaped-pattern AST or keep current char scan, which probes show consistent) and use it for the span regex.
N2 **Structural fuel does not charge `field:` sibling scans (`structural.rs:738,752`).** Neighbor/End `inside` with `field:` scans the parent's field-children (`.any(..) == node_id`) per candidate for one charge total, contradicting `structural.rs:18-21`. Reproducer: 8,000 `let`s in one block, `pattern: let $X=$Y;` + `inside: fn…` with `field: body` (neighbor) → **9.2 s, Ok at fuel=200,000** vs no-`field` twin 34 ms (64M uncharged sibling visits; fuel=30k rejects both on ordinary charges). Fix: iterate manually with `fuel.charge()?` per sibling, or an O(1) field-of-child lookup where ast-grep exposes one.
### LOW (3)
N3 **`any`-branch-only fix/constraint vars expand empty (`structural.rs:604-610`).** `defined_vars` unions all `any` branches but only the taken branch's captures exist; missing vars expand to `""`. Reproducer: `fix: "let $Z = 9;"` with `any:[pattern "let $Z = 1;", kind let_declaration]` → `fix_preview` `"let  = 9;"` on 3 of 4 matches. Fix: must-defined analysis — fix/constraint vars must be defined in *every* `any` branch.
N4 **Index path at `follow_symlinks=true` misses dir-symlink descendants.** `scode-index` walks `follow_links(false)` (`crates/scode-index/src/ignore_engine.rs:111`), so files under a dir symlink never enter the index; probe: walker finds `dirlink/file.txt`+`dirlink/sub/inner.txt` (text and structural), index finds neither, `partial=false`. File-symlink policy itself is consistent. Fix: document the limitation on `search_text`/`search_structural` (the enumeration fix belongs to scode-index).
N5 **Sink-panic cleanup waits for the index prefilter scan (`text.rs:850-880`, `pool.rs:385`).** The prefilter checks only the cancel token; a sink panic stops the pool window but not the producer's `thread::scope` scan, so the panic propagates after the scan ends (18 ms @1500 files measured; ~0.5 s est. @100k). Bounded, no leak (joins verified). Fix: pass a pool stop flag into the prefilter filter closure.
Carried PARTIAL (not re-counted): W9 M5 p50 edge and L7 language coverage (above).

## Fuzz (scratch release crate under `$HOME/cache/w11-search`, deleted after; 480 s total)
| Category | Result |
|---|---|
| rg differential incl. first-submatch spans vs `rg --json`, 150 s, workers 1/2/4 (literal incl. metachars, smart, whole-word literal+regex, CRLF, unicode) | 15,539 cases; **line sets exact in every category**; 758 span failures, all regex+Smart = N1. W9 categories: line-set 0, cancel-prefix 0, structural-count 0; span category residual confined to N1 |
| Cancel prefix vs w=1 baseline, sink-panic joins, cancel-return hammer (90 s + 60 s rerun) | clean rerun 39,175 iters / 0 (prefix, report==sink, max cancel→return 8 ms); panic probes join; hammer bad=0. First run's 14 failures were a probe bug (`at=0` never cancels), fixed and rerun clean |
| Structural known-count (stopBy neighbor/end, field, fuel), 60 s | 126,942 checks / 0 failures (~21k corpora × 6 rules); structprobe: 10/10 bad YAML rejected, deep-20k absent-`has` fuel-rejected in 115 ms, wide-block `field:` timing = N2 |
| Palette unicode vs independent oracle, 30 s | 3,926,606 cases / 0 with ASCII-folding oracle for ASCII queries per `palette.rs:86-89` (first oracle unicode-folded K→k: 79,574 artifacts; implementation matches its documented ASCII-insensitive contract) |
| Caps / non-UTF-8 / symlink-hidden / prefilter | cap=3 dense 7 ms done=`[3]`; cap=37 subset of full; cap=0 clean; non-UTF-8 ranges 8/8 lossy-coherent; prefilter walker==index 10/10 queries (1,100 files incl. unicode + literal-metachar smart); symlink matrix equal except N4 |

## Benches (Divan rerun, release; W10 → W11; run1 load 12.3 on 6 cores, reruns load 2.9–5.4)
| Bench | W10 | W11 | Verdict |
|---|---|---|---|
| 100k worst-index first (budget p50 400 ms / p95 1.5 s) | p50 401–413 ms | p50 427–441 ms, p95 475–494 ms | MARGINAL (M5 PARTIAL stands) |
| 100k worst walker first | p50 228–331 ms | p50 292–393 ms, p95 ≤1.58 s | PASS within load noise |
| 100k full literal (report only) | p50 849–903 ms | p50 935–1063 ms @load 2.9 | no >20% regression at comparable load |
| 100k full regex (report only) | p50 888–913 ms | p50 1102–1700 ms @load 4–5.4 | FLAG: +21% at best rep, load differs — rerun unloaded before attributing |
| structural 10k full / first | p50 141–155 ms / p95 ≤1.5 ms | p50 140–167 ms / p95 ≤2.4 ms | PASS (budgets 8 s / 300 ms) |
| palette 10k (p95 ≤16 ms) / cancel 100 MB (p95 ≤50 ms) | p50 0.19 ms / 1.12–1.20 ms | p50 0.209–0.218 ms, p95 ≤0.31 ms / p50 1.07–1.15 ms, p95 ≤1.18 ms | PASS / PASS |

## Ranked remaining optimizations (estimates labelled)
1. N1 AST-based smart-case for the span regex — correctness; one AST parse per query (est. µs).
2. N2 charge `field:` scans (or O(1) lookup) — 9.2 s pathological rule becomes fuel-bounded ≈ its 34 ms no-field twin (measured twin; est. fix effect).
3. M5 candidate dispatch without full byte-containment rescan — measured floor ~430 ms p50 here; bigram/posting index is the PRD-named path (est. only).
4. N5 stop-flag into prefilter; pool 2 ms drain polls (`pool.rs`) — index-path panic/cancel latency (est. small).
5. N3 must-defined vars — validation-only, no runtime cost.

## Owner notes
- One `cancel_props` failure in the first combined run under load ~12 (detail lost to a truncated log tail); 20/20 reruns pass (15× + 5× `--test-threads=32`). Suspected unverified entry-race flake in `stale_results_dropped`'s sink-entry assert vs the W10 linearization caveat; worth a stress harness, not counted as a finding.
- W10's proposed PRD amendments (090 §5 index policy/partial/binary wording, 100 §2 worst-case fixture, 050 §6 packs note, 120 traceability) remain accurate; add smart-case = grep-regex AstAnalysis semantics (N1) and `field:` fuel charging (N2).
- `require_git(false)`, `#![forbid(unsafe_code)]`, `deny(missing_docs)` unchanged. Scratch `$HOME/cache/w11-search{,-target}` deleted after this review; bench fixtures under `$HOME/cache/w6-search-fixtures` are the bench harness's own and remain.