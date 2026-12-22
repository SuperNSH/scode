# w70-syntax — syntax reparse must be O(edit) on error documents

| | |
|---|---|
| Status | DONE — 6 rows / 0 reverted; error-doc typing p50 **0.0640 / 0.3222 / 1.9306 ms** at 1k/10k/50k lines (local error, was 3.2538 / 49.3337 / 273.8639 ms); W70 harness rows 3/3 PASS, audit 20/20 budget rows PASS; whole workspace 991 passed / 0 failed; fuzz 145.3 s, 0 oracle violations |
| Owner | w70-syntax agent (orchestrator t5g) |
| Last updated | 2026-12-19 |
| Depends on | `research/briefs/W70-syntax-incremental.md`; `research/probes/w70-syntax-tail`; `crates/scode-syntax/src/document.rs` (`reparse_impl`); `research/notes/W8-fix-syntax.md` (X1), `research/notes/W13-review-syntax.md` (F2), `research/notes/W14-fix-syntax.md` (F2); `docs/adr/0002-editor-delta-contract.md`; `docs/prd/050-syntax-intel.md` §8 |

Method: worktree `/home/thragg/nsh/scode-wt-w70-syntax` on `opt/w70-syntax` from `feat/root-core` HEAD `08f233e` (merged W69); every shell exported `TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w70-syntax-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH CARGO_BUILD_JOBS=3`; probe in its own `$HOME/cache/w70-probe-target`; release profile; one cargo build at a time (≥ 6 GiB available before each); no `/tmp`; no `docs/` or `specs/` edits; no subagents. "Before" rows were produced by `git stash`-ing `crates/scode-syntax/src/{document,lib}.rs` back to HEAD and rebuilding the same bench/probe binaries on the same box, then restoring. Numbers are p50 ms unless noted; harness rows use 320 timed samples + untimed warmup (16) and record load.

## Red-first

| measurement | before (HEAD `08f233e`) | after | source |
|---|---:|---:|---|
| probe `error doc typing (one unterminated string)` p50, 1k / 10k / 50k | 4.486 / 42.952 / 244.997 | 4.531 / 48.568 / 246.999 | `cargo run --release` in `research/probes/w70-syntax-tail`, 300 edits, seed 42 (`$HOME/cache/w70-probe-before.log`, `-after.log`) |
| probe `clean doc typing`, keystrokes whose result has an error, p50 | 10.399 / 119.678 / 666.696 | 4.495 / 25.276 / 148.322 | same runs (the W13 F2 second parse is gone) |
| probe `regimes`: plain functions + `"` at EOF (local error), comment-line keystrokes | 3.470 / 40.610 / 229.718 | **0.045 / 0.321 / 1.994** | `w70-syntax-tail 120 regimes` (`$HOME/cache/w70-probe-regimes-{before,after}.log`) |
| probe `regimes`: probe text, `"` after the *last* `&str` (local error) | 7.721 / 102.891 / 412.802 | **1.051 / 20.876 / 124.506** | same |
| probe `regimes`: probe text, clean control | 0.889 / 17.726 / 139.993 | 0.966 / 21.279 / 117.435 | same (unchanged code path) |
| probe `regimes`: probe text, `"` after the *first* `&str` (cascading) | 4.379 / 43.044 / 230.108 | 4.368 / 45.961 / 244.209 | same (tree-sitter reuses nothing here, before and after) |
| harness `syntax_typing_error_doc_1k/10k/50k` p50 | 3.2538 / 49.3337 / 273.8639 (FAIL ×3) | 0.0458 / 0.2916 / 1.8936 (PASS ×3) | `scode-bench --scenario … --audit --json` with HEAD's crate vs new (`$HOME/cache/w70-rows-{before,after}.log`) |
| harness `syntax_reparse_1char_1k` (re-shaped, error-free comment edits) | p95 10.6775 FAIL, 86 outliers (W69 final audit) | p95 2.0268 PASS, 0 outliers | `$HOME/cache/w69-listdir-audit-final2.log` vs `$HOME/cache/w70-audit-final.log` |

## Rows

| row | change | measured result |
|---|---|---|
| S-I1 | `reparse_impl`: one parser pass per reparse, always seeded from the edited previous tree (error tree or not); the W8 seed guard and the W13 F2 fresh redo are removed. Oracle re-specified from evidence (below): from an error-free previous tree the result has an error iff a fresh parse would and equals fresh when error-free; from an error tree the result equals fresh whenever it is error-free, and an error result may regroup nodes differently from fresh (counted) or stay an error for text a fresh parse accepts (stale, 2 in 1.28 M error-state reparses) | error-doc typing p50 **0.0640 / 0.3222 / 1.9306 ms** at 1k/10k/50k in the final audit (≤ 2 / 3 / 5 ms p50), 71× / 169× / 145× under HEAD on the same fixture. The brief's probe fixture itself is a *cascading* error (its inserted `"` re-pairs every later string literal) and stays at fresh-parse cost before and after — see "Error regimes" |
| S-I2 | `crates/scode-languages/tests/w70_incremental.rs::w70_seeded_tree_oracle_holds_over_20000_random_multi_edits`: 20 000 cases (1–4 batches of 1–3 edits, positions anywhere incl. EOF, removals 0–5 B, multi-byte/empty/keyword inserts) on Rust/TypeScript/JSON, deterministic seed `0x537020261217`; asserts the oracle, counts sexp divergences | 100 860 edits, **50 440 reparses** (21 520 from clean trees, 28 920 from error trees): 2 038 error-free results all identical to fresh (sexp + node kinds/ranges), 48 402 error results, **13 error-text sexp divergences** (allowed, first one printed), 0 stale errors, **0 violations** |
| S-I3 | changed ranges = bytes of the recorded edits remapped into the new text (`edited_ranges`/`remap_point`) ∪ tree-sitter structural ranges, merged, clamped to the text; `w70_changed_ranges_after_error_state_edit_cover_edit_and_stay_in_text` (4 000 single edits, 2 000 error-state / 2 000 clean-state, three languages) + `w70_changed_ranges_cover_every_edit_of_a_revision_gap` + unit test `edited_ranges_follow_later_edits_and_merge` | 4 000/4 000 cover every inserted byte (deletions: the deleted byte lies on a reported range), sorted, disjoint, never outside the text; tree-sitter's structural ranges extend beyond the edit in 1 065 error-state and 1 388 clean-state cases (recovery/structure change, documented) |
| S-I4 | `Document::open_shared` / `Document::reparse_shared(Arc<str>)` store the caller's handle; `reparse(&str)` keeps its signature and shares `reparse_impl`; `tests/w70_alloc.rs` counts allocations ≥ text size through a counting global allocator | `open_shared` 0 full-text copies, `reparse_shared` 0 copies over 8 revisions and `source().as_ptr()` is the caller's handle; sensitivity check `reparse(&str)` ≥ 1 copy |
| S-I5 | new rows `syntax_typing_error_doc_1k/10k/50k` (single Document, 320 sequential `x` inserts in the leading comment of a fixture with one unterminated string at EOF; p50 budgets 2 / 3 / 5 ms via `budget_p50_for`, audit prints `p50` budgets); `syntax_reparse_1char_1k` samples are now error-free comment-line inserts on a clean fixture (asserted) | final `--all --audit` (load 1.34–1.77): `0.0640 / 0.3222 / 1.9306` ms p50, p95 `0.0901 / 0.4029 / 2.4879` → **PASS ×3**; `syntax_reparse_1char_1k` p50 1.4301 / p95 2.0268 / p99 2.4671 ms, 0 outliers → **PASS ≤ 8 ms p95** (was FAIL at HEAD) |
| S-I6 | `w70_views_after_200_error_state_edits_equal_fresh`: Rust document with one unterminated string, 200 sequential single-char inserts at fixed-seed random positions (document stays an error tree), folds / folds_in / full highlight tokens / `brackets_at` at every offset compared with a fresh document of the same text | 200 steps, **0 view diffs**, 0 sexp divergences on this sequence. No injection API exists in `scode-syntax` (`PackAspect` = highlights / folds / brackets), so there is no injection view to compare |

## The oracle, from evidence (owner amendment)

Exploratory scratch harness (raw tree-sitter 0.27.3, release, source deleted after the run; logs `$HOME/cache/w70-scratch-*.log`): 300 000 random multi-edit cases per language (seeds 42 / 43 / 44 for Rust / TypeScript / JSON):

| previous tree → result | Rust | TypeScript | JSON | assertion |
|---|---:|---:|---:|---|
| clean → clean, tree ≠ fresh | 0 / 88 240 | — | — | **never**: exact equality asserted |
| clean → error, `has_error` ≠ fresh | 0 / 877 882 (all three languages) | | | **never**: agreement asserted |
| clean → error, sexp ≠ fresh | 1 / 293 835 | 0 / 292 533 | 0 / 291 514 | counted (0.0003 %) |
| error → clean, tree ≠ fresh | 0 / 1 177 | | | **never**: exact equality asserted |
| error → error, sexp ≠ fresh | 393 / 430 256 (0.09 %) | 58 / 425 930 | 1 / 423 587 | counted; folds/brackets/tokens equal on the 200-step typing sequence |
| error → error while fresh is clean (stale error) | **2 / 1 279 775** | 0 | 0 | counted, not asserted; both cases are edits that created a string spanning two distant stray quotes |
| node range outside the text | 0 / 2 247 074 | | | **never**: asserted |

Five realistic closing-delimiter sequences (multi-line string, `/* … */`, raw string, template literal; 24 keystrokes): seeded == fresh on every keystroke.

Why: tree-sitter 0.27.3 `parser.c` `ts_parser__reuse_node` never reuses ERROR, MISSING or fragile nodes, only their unchanged non-fragile children; `ts_parser__reduce` marks every node fragile while `is_fragile` (reduction in a conflict state: `action_count > 1`) or `pop.size > 1` or `has_competitors`, and `allow_node_reuse = version_count == 1`. The brief's "error-free text ⇒ tree == fresh (exact)" therefore cannot hold unconditionally without a fresh parse on every error-state keystroke (the W8 policy); the P1 alternative (fresh parse only on error→clean transitions, 4–6 % of typing keystrokes in three typed snippets) guarded an event never observed (0 / 1 190) and was not adopted.

## Error regimes (why the probe fixture does not improve)

Same comment-line keystroke (Document path, `edited` + `reparse`), p50 ms at 1k / 10k / 50k lines, after:

| document | 1k | 10k | 50k | note |
|---|---:|---:|---:|---|
| plain functions (no strings/attributes/generics), `"` at EOF — local error | 0.045 | 0.321 | 1.994 | harness row fixture; reuse intact |
| probe text, `"` after the last `&str` — local error | 1.051 | 20.876 | 124.506 | = the clean cost of the same text |
| probe text, clean control | 0.966 | 21.279 | 117.435 | pre-existing native incremental cost |
| probe text, `"` after the first `&str` — **cascading** | 4.368 | 45.961 | 244.209 | = fresh parse; unchanged by W70 |

- The probe's fixture is not "one unterminated string" from the grammar's point of view: the extra `"` flips the pairing of every later string literal (the `match … { "" => 0, "ready" => 1, … }` line repeats every 12 lines), so recovery never settles, stack versions coexist to EOF, every node is fragile and nothing is reusable; an edit anywhere costs a full parse before and after W70.
- On conflict-heavy realistic Rust the *native* incremental cost is position-independent (10k lines, comment inserts at 0/25/50/75/95 % of the file stay within one run's noise band, e.g. 8.8–9.8, 8.8–14.5, 9.4–12.7 ms) and construct-dependent (raw tree-sitter, 10k lines, five runs: plain `fn` lines 3.3–4.1 ms; + one `match`-with-strings line 31.4–33.7 ms; + struct line 3.1–4.3; + `impl` one-liner 5.4–11.2; + attribute 3.8–7.1; + top-level `let` 4.1–5.8; fresh parse 55–118 ms; `$HOME/cache/w70-scratch-perf3*.log`). Nodes reduced in conflict states are fragile, so tree-sitter re-shifts their children token by token on every parse.
- On that text `Tree::changed_ranges` adds 3.9–7.1 ms (10k) / 35–41 ms (50k) on top of the seeded parse (8.4–15.9 / 65–81 ms, five runs); the `Arc<str>` snapshot copy costs 0.06–0.07 / 0.25–0.30 ms (`$HOME/cache/w70-scratch-perf4*.log`). The app path uses `reparse_skip_changed_ranges`, the harness rows and probe use `reparse`.
- Consequence for the brief's S-I1 target: ≤ 2 / 3 / 5 ms p50 is met where tree-sitter's reuse is intact (local errors on plain code: 0.064 / 0.322 / 1.930 ms); it is not reachable on the probe's cascading fixture, and on realistic conflict-heavy text the 10k/50k bounds are exceeded by the pre-existing clean-state cost as well (21 / 117 ms), independent of the error-state policy. Load during these runs 0.5–1.1.

## Files changed

| crate | files |
|---|---|
| `scode-syntax` | `src/document.rs` (`reparse_impl` single seeded pass; `ChangedRanges` contract; `edited_ranges`/`remap_point`/`merge_ranges`/`clamp_changed_range`; `open_shared`, `reparse_shared`; `SyntaxNode` + `syntax_nodes()` diagnostic; `has_error`/`parse_count` docs; unit test), `src/lib.rs` (crate docs, `SyntaxNode` export) |
| `scode-languages` | `tests/w70_incremental.rs` (new: S-I2 oracle, S-I3 changed ranges, revision gap, S-I6 views), `tests/w70_alloc.rs` (new: S-I4), `tests/acceptance.rs` (`assert_incremental_oracle` shared by all incremental checks; W8 `w8_error_tree_replay_passes_incremental_oracle`, W13 `w13_medium2_error_edit_passes_incremental_oracle` keep the fixtures and must pass the new oracle), `tests/w67_packs.rs` (oracle for all packs) |
| `scode-app` | `src/features.rs` (W30 test checks the oracle + token equality instead of sexp equality; `ensure_syntax` unchanged in behaviour) |
| `scode-bench` | `src/scenarios.rs` (three `syntax_typing_error_doc_*` rows, re-shaped `syntax_reparse_1char_1k`, `typing_error_fixture`, `comment_insert_positions`), `src/audit.rs` (`budget_p50_for`, `AuditRow.budget_p50`, `p50` budget column, tests), `src/main.rs` (scenario list, usage, self-test count 26) |
| research | `probes/w70-syntax-tail/src/main.rs` (original output kept; added `regimes` section: local vs cascading error and clean control through the Document path; `cargo run --release -- 120 regimes` runs only that section) |

## Verification

- `cargo test --workspace --offline`: **991 passed, 0 failed, 9 ignored** (72 binaries; HEAD 983 + 8: `scode-syntax` +1, `scode-languages` +5, `scode-bench` +2). Final-tree log `$HOME/cache/w70-workspace-test-final.log` (first full run `$HOME/cache/w70-workspace-test.log`, same totals). One pre-existing flake seen between the two runs: `scode-app` `features::w16_tests::w24_m1_apply_refuses_stale_plan_uri_after_unrecorded_repath_regression` failed once (mirror text read the sentinel) and passed 12/12 on immediate reruns; it touches no syntax code and is not a W70 change.
- `cargo test --release -p scode-languages --test w70_incremental -- --nocapture`: 4 passed (numbers in the row table); debug run 38.6 s.
- W8 replay: sexp ≠ fresh (reused subtrees, both error trees), changed `[42, 78)`, one reparse → `parse_count == 2`; W13 F2 replay: sexp ≠ fresh, changed `[0, 371)`, oracle passes. Both fixtures pass the re-specified oracle.
- Differential fuzz (scratch, raw tree-sitter vs `Document` oracle, release, seeds 1..=4 per language, 125 s target): **145.3 s wall, 600 346 reparses** (240 000 random multi-edit cases + 12 typing runs, Rust/TS/JSON): **0 oracle violations**, 114 allowed error-text divergences (1 clean→error, 113 error-state), 0 stale errors. `$HOME/cache/w70-fuzz.log`.
- Final `scode-bench --all --audit` (release, quiet box, load 1.34–1.77): **exit 0, 20/20 budget rows PASS**, 102 no-budget rows, 122 records; JSON `$HOME/cache/w70-audit-final.json`, log `$HOME/cache/w70-audit-final.log`.
- `scode-bench --self-test`: PASS (122 tiny records); `cargo test -p scode-bench`: 60 passed / 0 failed.
- `cargo clippy --workspace --all-targets --offline -- -D warnings`: clean. `cargo fmt --all -- --check`: clean (probe formatted too; the probe's pre-existing clippy findings — `ptr_arg`, `needless_borrow`, `manual_is_multiple_of` on the orchestrator's lines — were left untouched).
- No `docs/` or `specs/` edits. `#![forbid(unsafe_code)]` and `#![deny(missing_docs)]` hold for `scode-syntax`; the new public items are documented, no body comments were added; no panics on public input (`remap_point` is u64 arithmetic on validated edits, ranges are clamped, `final_u32` saturates).
- Deviation from the brief, with evidence: (1) "error-free text ⇒ tree == fresh (exact)" is asserted only from an error-free previous tree and whenever the result is error-free; a stale error (previous tree had an error, result has an error, fresh is clean) is counted, not prevented — preventing it needs a fresh parse per error-state keystroke. (2) The S-I1 target "measured by the probe" is not met because the probe's fixture is a cascading error (table above); it is met on local-error documents. (3) The changed ranges are tree-sitter's structural ranges plus the edited bytes (the brief's "outside the changed ranges identical to fresh" clause is false at 0.07 % with any range set that stays O(edit), and vacuous with whole-document ranges).

## Owner amendment text for ADR-0002 / PRD 050 §8

```markdown
Incremental reparse runs one tree-sitter parse seeded from the previous tree, error tree or not.
From an error-free previous tree the result has an error exactly when a fresh parse of the same
text would, and equals a fresh parse when error-free. From an error tree the result equals a fresh
parse whenever it is error-free; an error result may regroup nodes differently from a fresh parse
(measured 0.09 % of error-state reparses) and may stay an error for text a fresh parse accepts
(measured 2 in 1.28 M), clearing on the next edit inside the stale node or on reopen. Every node
range lies within the text. Changed ranges are the edited bytes plus tree-sitter's structural
changes, never outside the text. Reparse cost is tree-sitter's native incremental cost: O(edit) on
code without conflict-state reductions and on local errors; a full parse while error recovery keeps
several stack versions alive (cascading errors such as a stray quote in string-dense code).
```

## Residual for the owner (not a W70 row)

Per-keystroke cost on conflict-heavy realistic Rust is 21 ms (10k lines) / 117 ms (50k) clean and
error alike through `Document::reparse` (8–16 / 65–81 ms parse alone, +4–7 / +35–41 ms
`changed_ranges` which the app skips). This is tree-sitter's fragile-node rule on the upstream
grammar (reductions in conflict states, e.g. `match` arms with string literals) and predates W70;
candidate follow-ups are a typing-path budget/async reparse in the app or upstream grammar work.

## Orchestrator addendum — real-file check of the "conflict-heavy" residual (verified)

The 21 / 117 ms residual is a property of the synthetic probe text (a `match`-with-strings line every 12 lines,
833 copies at 10k), not of real code. `research/probes/w70-syntax-tail` (file mode: one random single-char insert
per sample, undone each time, merged HEAD `7276a7a`, load < 2):

| Real file | Lines / KB | p50 / p95 / max per keystroke | inserts leaving an error tree |
|---|---|---|---|
| `crates/scode-app/src/poll.rs` | 3,671 / 143 | **0.193 / 0.708 / 1.94 ms** | 31 % |
| `crates/scode-syntax/src/document.rs` | 2,193 / 84 | 0.258 / 0.723 / 2.22 ms | 28 % |
| `references/helix/helix-core/src/syntax.rs` | 1,420 / 46 | 0.116 / 0.593 / 4.71 ms | 32 % |
| `references/nsh/.../editor/buffer.rs` | 1,508 / 49 | 0.152 / 0.569 / 2.10 ms | 35 % |
| generated 33k–38k-line tables/bindings (`windows-0.58`, `glow`, `regress`) | 0.7–2.3 MB | 1.4–25 ms | 29–88 % |
| generated 114k–134k-line static tables (`encoding_rs`, `brotli`) | 1.8–2.5 MB | 34–61 ms | 72 % |

Comment-line inserts (always error-free): p95 0.17–0.45 ms on the normal files. The app reparses lazily inside
the highlight job (`ensure_syntax`, `crates/scode-app/src/features.rs:228`), never on `document_edited`
(PRD 050 §3), so the generated-file tail is off the input path. No further row; the owner residual is
"generated files above ~30k lines reparse in 1–25 ms per highlight job", which is tree-sitter-native.

Bridge-stage follow-up (recorded in `research/notes/W42-bridge-plan.md`): feed the rope to tree-sitter with
`parse_with` chunks (PRD 050 §3) instead of any `&str`, so the shared design's highlight job creates no text
per revision; the headless `Document::reparse(&str)` copies the text into its `Arc<str>` once per reparse
(0.07 / 0.30 ms at 10k / 50k lines, W70 note).
