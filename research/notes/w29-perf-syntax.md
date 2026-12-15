# W29 — w29-perf-syntax: scode-syntax + scode-languages to the floor

| Status | complete — probe-measured, read-only on crates/docs/specs |
| Owner | w29-perf-syntax |
| Last updated | 2026-12-15 |
| Depends on | `research/briefs/W29-common.md` + `research/briefs/W29-perf-syntax.md`; budgets `docs/prd/050-syntax-intel.md` §8 lines 165–170 |

Method: probe binary (`research/probes/w29-perf-syntax/probe/`), `--release`, ≥3 warm-up + ≥30 timed reps (120–320 for reparse), `black_box` in/out, CountingAllocator (`crates/scode-bench/src/alloc_tracker.rs` copied verbatim; Rust-side only — tree-sitter C allocs invisible). Runs 1–4 on this VM; 1-min load 2.5–4.5 at run starts (siblings building) → **all p95 untrusted**, p50/min + same-run oracles primary. Oracles (same run): memcpy 60,388 B = 0.0012 ms, memchr-count = 0.0013 ms. Fixtures: dense `rust_lines(1000)` = 60,388 B (harness, `crates/scode-bench/src/fixtures.rs:69`), sparse `rust_source(1000)` = 21,596 B (`crates/scode-syntax/benches/syntax_bench.rs:37`). DIAG2/DIAG3 manual loops time the op with Document/tree drop (~0.42 ms, measured) outside the window; `†` rows include that drop inside timing. cpu_ms only valid for non-prep atoms (prep excluded from wall/alloc, included in cpu ticks).

## 1. Hot-path map

| Path (`file:line`) | p50 ms (runs 1–4 range) | allocs/op · B/op | PRD budget | Verdict |
|---|---|---|---|---|
| `Pack::compile` rust (`crates/scode-syntax/src/pack.rs:193`) | 23.0–24.3 | 930 · 457,435† | ≤5 ms/pack (050:170) | MISS — floor §3 |
| `register_all` rust+json (`crates/scode-languages/src/lib.rs:217`) | 23.2–24.0 | 1,018 · 474,813† | ≤5 ms/pack | ≈ rust alone; json adds <0.1 ms |
| `Query::new` highlights direct, 94 patterns, 3,659 B | 18.1–19.3 | 910 · 453,028 | — | dominates compile |
| `HighlightConfiguration::new` (`pack.rs:210`, locals/injections = `""`) | 19.8–20.5 | 914 · 457,121 | — | = direct + 2nd empty `Query::new` |
| `Query::new("")` rust grammar (locals/injections atom; no such files ship) | 1.76–1.94 (min 1.69) | 0 Rust | — | fixed cost per rust `Query` |
| `Query::new` folds (1 pat, 114 B) / brackets (2 pat, 40 B) (`pack.rs:282`) | 1.7–2.5 / 1.7–2.0 | 7–8 · ~100–200 | — | each ≈ fixed cost |
| `Query::new` json highlights (6 pat, 353 B) | 0.006–0.009 | 12 · 612 | — | cost is rust-grammar C-side |
| `Document::open` dense (`document.rs:867`) | 5.66† (~5.2 excl. drop) | 1 · 60,408 | via initial ≤30 (050:165) | = fresh parse floor |
| `edited` (`document.rs:903`) | 0.002 (DIAG2) | ~0 | record-only (050 §4) | ✓ µs, Tree::edit cheap |
| reparse clean 1-char (`document.rs:947`) | 0.97–1.10 (DIAG2) = seeded parse 0.64 + `changed_ranges` 0.25 (DIAG3) | 2 · 60,440† | ≤8 ms p95 (050:166) | ✓ |
| reparse error-redo (`document.rs:984`) | 7.28 (DIAG2 pos0) = seeded 0.80 + fresh ~4.7–5.5 + changed ~0.4 | 3 · 60,728† | ≤8 ms p95 | marginal — tail driver |
| harness edited+reparse, 320 random positions | p50 1.39–1.67, p95 8.3–10.2 (untrusted) | 2.4 · 60,709† | ≤8 ms p95 | MISS* — 85/320 (26.6%) edits land ERROR; **all** >4 ms samples are error edits, clean p50 0.97 in every quartile (DIAG) |
| `highlight` full dense (`document.rs:1123`), 4,655 tokens | 5.1–5.4 | 26 · 329,672 | ≤30 ms (050:165) | ✓ |
| `highlight` 4 KiB changed block after reparse | 0.82† (vs full-after-reparse 5.39†) | 6 · 21,496 | slice budget | ✓ ~6× cheaper |
| `folds()` whole dense (`document.rs:1280`) | 2.8–3.4 | 1 · 4,096 | ≤1 ms (050:168) | MISS dense; sparse 0.72 ✓ |
| `folds_in` 4 KiB (`document.rs:1308`) | 0.67–0.74 | 1 · 256 | ≤1 ms | ✓ |
| `brackets_at` cached (`document.rs:1399`) | 0.0013 (DIAG2); cold 0.65† | 1 · 16 | none stated | ✓ floor |

Fresh parse floor (DIAG3, drop-excluded): 4.71 ms / 60,388 B ≈ 3,900× the memcpy oracle. Parser reuse already: `Parser::new`+`set_language` 0.0002 ms, `QueryCursor::new` 0.0001 ms, `input_edit` 0.031 ms mid / 0.063 ms end, `Arc::from(text)` 0.0012 ms, capture-kind map 0.0004 ms — all µs atoms (one `NO` row below). Source reaches tree-sitter as `&str` slice → zero-copy callback (`tree-sitter-0.27.3/binding_rust/lib.rs:926`); no `set_timeout_micros` anywhere in `crates/` (grep) — highlight slices are bounded instead by deadline + 4 KiB segments + node caps (`document.rs:1123`).

## 2. Opportunities ranked by measured gain

Equivalence invariant for every row: fresh-open ≡ incremental (sexp + tokens) — guards `assert_matches_fresh` (`crates/scode-languages/tests/acceptance.rs:84`), proptest `incremental_equals_full_after_100_random_edits` (:182), `w13_medium2_incremental_sexp_matches_fresh_when_edit_introduces_error` (:1335); technique per `rust-fast-path-equivalence` (oracle kept callable, shortcut must match on sexp+tokens+errors).

| id | Change (`file:line`) — measured before → after | Invariant + guard | Effort | Verdict |
|---|---|---|---|---|
| O1 | App: drop redundant reopen-on-`has_error` after successful `reparse` (`crates/scode-app/src/features.rs:91` discards ranges, reopens fresh; Document F2 redo at `document.rs:984` already guarantees fresh-equivalence). Error keystroke composed: reparse 7.28 + reopen ~4.7–5.2 (atoms `open`/DIAG3 fresh) ≈ 12.1 → 7.28 ms (estimate, composed) | Relies on F2 contract; guards above + `reparse_error_tree_falls_back_to_fresh_parse` (:893) | S | **DO** |
| O2 | Caller highlights changed+viewport only via existing range API (`document.rs:1123`; PRD 050 §4 step 3): full-after-reparse 5.39† → 4 KiB block 0.82† ms measured (same drop contamination both sides); probe EQUIV block == clip-merge(full) PASS | `highlight_slicing_progresses_and_concatenates_to_full` (:424) | S | **DO** |
| O3 | Bypass `HighlightConfiguration` for highlights (`pack.rs:210` → direct `Query::new` + existing capture-kind map `pack.rs:244`): HC 19.8–20.5 → direct 18.1–19.3 ms (−1.4…−1.9 ≈ empty-query floor; HC runs a second `Query::new("")`, tree-sitter-highlight `highlight.rs:371`) | Same `Query` object; guard `golden_rust_tokens` (:107) + probe token EQUIV | S | **DO** |
| O4 | Lazy folds/brackets compile-on-first-use (`pack.rs:282`): compile-full 23.0–24.3 → highlights-only 18.8–22.9 ms (atom sum −3.4 ms = two fixed-cost queries; run4 −4.1); pays ~1.7 ms once at first `folds`/`brackets_at` | Warnings move to first use; guard `broken_query_disables_only_that_aspect` (:261) | M | **DO** |
| O5 | Opt-in `changed_ranges` (`document.rs:996`): skip `ts_tree_get_changed_ranges` when caller discards it (only prod consumer does, `features.rs:91`): clean 0.97 → ~0.72 (−0.25, DIAG3 component), error 7.28 → ~6.9 (−0.38) | Ranges unchanged when requested; guard `reparse_changed_ranges_noop_and_edit` (:521) | M | **DO** |
| O6 | Prune 16 unmappable patterns (`@punctuation.bracket/delimiter`, `@operator` → NONE; verified capture list probe `CAPTURE`): 94→78 patterns, direct Query −0.9…−1.3 ms (runs 1/4; ~0 run2 — noise-level), tokens identical dense+sparse (EQUIV PASS) | `golden_rust_tokens` | S | **DEFER** — gain ≈ noise, diverges from verbatim upstream query |
| O7 | Speculative parallel seeded+fresh parse with cancellation | est. error 7.28 → ~5.5 ms (fresh floor); cancellation overhead **unmeasured** | L | **DEFER** |
| O8 | Keep seeded ERROR tree, skip fresh redo (`document.rs:984`): error 7.28 → ~1.05 ms est. (seeded 0.80 + changed 0.25) | **Breaks sexp==fresh** (`assert_matches_fresh:84` asserts sexp; probe divergence class per W13 F2 docs) | S | **NO** — invariant; owner relaxation to tokens-only flips to DO |
| O9 | Parallel `Query::new` (scope, 3–5 queries): wall 19.2–22.2 vs serial atom-sum ~21.5–23.3 (no consistent gain), CPU ticks ≥ serial (run1: 2.63 vs 2.43/op) | highlights dominates (Amdahl; `rust-parallel-cache`) | M | **NO** |
| O10 | Strip `#match?` predicates (6): compile 18.5 vs 18.1–19.3 (~0); runtime nopred highlight slower (5,238 vs 4,655 tokens, mean 6.43 vs 5.51 ms) | tokens change (probe EQUIV false, expected) | S | **NO** |
| O11 | Single-pass folds cursor vs segmented (`document.rs:1308`): raw single-pass 2.63 vs segmented 2.93 ms (DIAG2) | Drops W10 segment/depth bounds; guards `w10_medium1_folds_*` (:998,:1018) | M | **NO** — 0.3 ms not worth pathologies |
| O12 | Micro-atoms: `parse_with` 4 KiB chunks vs slice (5.23/6.84 vs 6.42/5.60 ms — noise, no gain), parser/cursor pooling, `input_edit` scan, `Arc` copy, `set_timeout_micros` (would break equivalence) | — | — | **NO** — measured µs/noise |

## 3. Floors reached (measurement that proves it)

- **register_pack ≤5 ms unreachable for rust highlights on this VM.** Warm minima: direct 16.5–16.6 ms, pruned 16.0–16.6 ms (runs 2/4). Decomposition: empty-query fixed cost 1.69–1.94 ms on rust grammar + 94 patterns (~0.18 ms/pattern avg — estimate from (18.4−1.9)/94); pruned+lazy+bypass still ≈17–18 ms. Hitting 5 ms needs ≤~20 pattern-equivalents (estimate) → drops token classes, `golden_rust_tokens` breaks. JSON 6-pattern query at 0.006 ms proves cost is rust-grammar C state construction, not scode code. Cold first `Query::new`: 21.0/22.0 ms (runs 1/4) vs warm p50 18–19 — cold page-in ≤~3 ms, **not** dominant (W7 hypothesis measured minor; run2 cold 32.5 was a load spike).
- **Reparse tail is structural, not load:** DIAG 320 positions — clean edits p50 0.95–0.98 ms all quartiles; error edits (26.6%) p50 6.5–7.8 ms, every >4 ms sample has_error. p95 ≤8 ms margin today: error-path p50 7.28 leaves ~0.7 ms before load spikes (p95 atoms 8.3–10.2 untrusted). With O5+O1 (app) error keystroke ≈6.9 ms at syntax layer — still thin; only O8 (invariant-breaking) gives ≥6 ms margin.
- Fresh parse 4.71 ms (DIAG3) is the floor for open/redo; seeded parse 0.64 ms + changed_ranges 0.25 ms is the clean-reparse floor (~0.72 ms with O5).
- Highlight full 5.1 ms ≤30 ms budget with 3.3× headroom; folds viewport 0.67 ms ≤1 ms; brackets cached 1.3 µs; edited 2 µs — no further headroom claimed.
- Allocations: clean reparse 2 allocs/60 KB (source snapshot); register 930 Rust-side allocs/457 KB (+ uncounted C) — no allocation lever found (`rust-ownership-reuse`).

## 4. For the owner

1. PRD 050 §8 register line → "≤5 ms/pack for ≤10-pattern grammars; rust highlights (94 patterns) ≤25 ms warm on reference VM; folds/brackets compile lazily on first use" — waive vs reference-hardware gate.
2. PRD 050 §8 folds line → specify fixture: "≤1 ms = `folds_in` 4 KiB viewport on dense 1k / whole-doc on sparse bench fixture; dense whole-doc `folds()` best-effort".
3. Invariant decision: keep sexp==fresh (recommended; O8 stays NO) or relax to tokens==fresh (unlocks O8, −6.2 ms on error edits).
4. `pack.rs:210`: drop `HighlightConfiguration` usage (ADR-0011 pin text unchanged, usage changes) per O3.

## 5. Probes

`research/probes/w29-perf-syntax/probe/` — standalone crate (empty `[workspace]`, copied lockfile, path deps), `src/main.rs` (all atoms + DIAG/DIAG2/DIAG3 + EQUIV checks), `src/alloc_tracker.rs` (verbatim copy), `highlights-full.scm.reference`. Re-run: `cargo run --release --manifest-path research/probes/w29-perf-syntax/probe/Cargo.toml` (env in README). Scratch logs `$HOME/cache/w29-perf-syntax/run{1..4}.log` (not committed); no `target/` in repo.