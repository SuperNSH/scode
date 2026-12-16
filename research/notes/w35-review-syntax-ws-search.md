
# W35 — re-audit after the W34 fixes (scode-syntax/languages, scode-index, scode-search)

| Status | complete — W33 F1-F8 re-proven against W34 merge c90fa1e on tree 8d8977f; HEAD advanced mid-audit to f836e4a (W31-fix-app, scode-app only, scoped crates unchanged) |
| Owner | w35-review-syntax-ws-search |
| Last updated | 2026-12-15 |
| Depends on | research/briefs/W35-review-syntax-ws-search.md, research/notes/w33-review-syntax-ws-search.md, research/notes/w34-fix-syntax-ws-search.md, research/notes/ROOT-CORE-SUMMARY.md section 12 |

**Verdict: PASS — 0 critical / 0 high / 0 medium / 2 low.** Every W33 F1-F8 is closed (F2 as a labelled characterization, its W30 red being impossible — disclosed by W34 and reproduced here). Attacks on the fixes found no wrong-result or lost-wake defect; the 2 lows are residual contract/composition edges.

Step 1 inventory of c90fa1e beyond the W33 rows: scode-syntax gains a tracing dependency and warn-at-first-use; incomplete highlight clips its end down to floor(next_from) (W34-disclosed deviation from outward snap); the watch helper unregisters an id when shutdown lands during register; the scode-app diff is test-only; Cargo.lock gains the scode-syntax to tracing edge.

## Findings

| id | sev | crate | file:line | what | reproducer | invariant | proposed fix |
|---|---|---|---|---|---|---|---|
| W35-L1 | low | scode-syntax | crates/scode-syntax/src/document.rs:1168,1175,1181; crates/scode-syntax/src/token.rs:211 | Empty-range, pending-edits and no-tree batches return next_from unsnapped, so it can sit mid-char; TokenBatch doc still contracts tokens clipped to [requested.start, next_from) although complete batches now clip to the snapped range (a token can start before requested.start) | probe syntax-snap: OBSERVE empty-inside-crab next_from=42 boundary=false; pending-edits next_from=42 boundary=false; syntax-edges: first-token start=41 for lo=42 | resume offsets are sliceable; clip contract as documented | snap early-return next_from (floor start / ceil end) or document next_from as a highlight-resume offset only; update token.rs doc to the snapped clip |
| W35-L2 | low | scode-syntax + scode-app | crates/scode-syntax/src/pack.rs:289; crates/scode-app/src/lib.rs:163 | The F4 warn surfaces only to a host that installs a tracing subscriber: no in-repo subscriber or init exists (grep), drain_warnings still has zero production callers, and App::new still discards register_all warnings, so the shipped composition stays silent for custom packs with broken lazy queries | grep tracing_subscriber crates/ gives none; probe lazy-warn OBSERVE no-subscriber drained=1 (event lost without a subscriber) | W33 F4: a broken aspect must surface a warning | install a subscriber or drain at first use in the app/host (a Notice event is owner API surface); builtin packs are valid, so no shipped-pack impact |

## Red-proof results (step 2; baseA = merge first parent ccf72cb, baseB = pre-W30 c19c295)

- w34_highlight_inside_multibyte_char_clips_to_char_boundaries: RED on baseA and baseB — token start 42 is not a char boundary for range 42..61 (W34 quote exact); PASS on HEAD.
- w34_o3_highlights_only_compile_beats_hc_style: RED on baseB — pack min=18.168ms must beat hc-style min=17.805ms by >= 1.0ms (load 2.50); PASS on baseA because that tree already contains the W30 direct compile (the first-parent pass is the template artifact — discrimination is against c19c295); PASS on HEAD pack=16.823 direct=16.485 hc-style=18.682.
- w34_o2_characterization_changed_block_highlight_equals_clipped_full: PASS on baseA (0.398ms), baseB (0.349ms) and HEAD (0.344ms) — characterization guard, not a regression proof, as relabelled.
- w34_highlight_after_one_char_edit_requests_viewport_only (app): PASS on baseA, baseB and HEAD — guard against future range expansion, disclosed impossible as a W30 red (App::highlight forwarding predates W30).
- w34_lazy_folds_warning_is_logged_at_first_use: RED on baseA — left: 0 right: 1, events [] (W34 quote exact); PASS on HEAD.
- w34_cancel_inside_final_on_match_suppresses_on_file_done_disk: RED on baseA — left: 5 right: 4 (exact); PASS on HEAD.
- w34_cancel_inside_final_on_match_suppresses_on_file_done_slice: RED on baseA — left: 1 right: 0 (exact); PASS on HEAD.
- w34_cancel_inside_final_on_match_suppresses_on_file_done (structural): RED on baseA — assertion failed: !continued (exact); PASS on HEAD.
- w34_watch_shutdown_during_wait_prevents_registration: compile RED on baseA (E0425 register_watch_staged x3); with a synthetic no-recheck helper spliced in, behavioural RED — shutdown during wait must cancel registration: 7, exactly W34 intermediate quote; PASS on HEAD.
- w34_watch_registration_retries_transient_failure_through_seam: compile RED on baseA (helper absent); PASS on HEAD (transient register failure retries to Ok(42) in 2 attempts through the production-path seam).
- w34_watch_succeeds_through_public_api_without_wait_ready: PASS on baseA and HEAD — success-path guard; the transient injection is the seam test above, which FileIndex::watch reaches via ensure_watch_subscription.

## Attack probes (step 3, all on HEAD, logs in probes/logs/)

syntax-snap PASS (token boundaries + clip-merge equality incl. crab at 4095 and range start 4096; see W35-L1 observations); lazy-warn PASS (exactly one warn per aspect single-threaded and under 32-thread concurrent first use; valid pack silent); search-cap-cancel PASS (cancel at cap, cancel inside on_file and on_file_done, external concurrent cancel with done_after_cancel=0); hc-real PASS (simulation 17.562ms vs real HighlightConfiguration 17.420ms, diff 0.142ms; direct beats real HC by 1.488ms — the F1 simulation is faithful); watch-concurrent PASS (16 racing watch() calls all Ok within 10ms, event delivered, close clean); W33 modes re-run PASS (syntax-edges with snapped expectations, syntax-lazy, search-edges, search-bundle, search-order now done_calls=4, watch-restart).

## Guards (step 4)

- Crate suites --all-targets (syntax, languages, index, search, app): 310 passed / 0 failed / 4 ignored, exit 0. Timing tests self-skip in debug; the release w34_ acceptance trio passes on HEAD (above).
- Ignored: languages incremental_p95_probe PASS (median 229.919us, p95 4.794ms, load 4.40); index TTL end-to-end PASS and rss_200k delta 43.6MiB < 80MiB PASS; app real_rust_analyzer PASS (first diagnostics 1.677s).
- Differential fuzz at least 120s per crate: syntax incremental_equals_full_after_100_random_edits PROPTEST_CASES=2000 release 124.48s PASS; ws conflict_props 130000+30000 debug 126.16s total plus scorer_agrees 100000 9.84s PASS; search cancel_props 60000 cases 129.78s PASS plus rg_parity PASS.
- Workspace once: 724 passed / 0 failed / 5 ignored, exit 0 (brief expected 713 at c90fa1e; the +11 are W31-fix-app tests merged mid-audit — verified 9+2 test additions, app-only diff, scoped crates untouched). Clippy --workspace --all-targets -D warnings exit 0; fmt --check exit 0. TLC skipped: c90fa1e touches no specs/ files and F6 aligns code to the existing SearchCancel invariant (TLC validates specs, not Rust).

## Re-measured numbers (step 5, W29 probes as-is; load noted)

- syntax (full probe run exit 0, load 4.41 to 3.70): reg_pack_compile_full p50 17.4505ms / min 16.7570ms / 911 allocs (W30 after: min 16.318ms); hl_changed_block4k_after_reparse p50 0.8842ms / min 0.7547ms vs hl_full_after_reparse_dense p50 6.3517ms (W30 block: 0.795ms) — both reproduce.
- index (probe copy ignoreset + idle-ignore-watch, load 3.66): patterns pass p50 51.212ms / min 42.672ms / 0 allocs / 0 B over 101101 paths (W33 min 42.780ms, 0/0); idle voluntary delta 1 per 10s (W30 after: 1) — both reproduce.
- search (unmodified probe builds and runs to DONE, load 3.48 to 3.78): slice_absent_5mb p50 0.4039ms / min 0.3776ms / 119.03 allocs / 13369 B; compile_slice_regex_small_total p50 2.8507ms / min 2.6984ms / 7603.03 allocs / 1794254 B — allocation counts identical to W30/W33.

## For the owner

1. W35-L1: snap early-return next_from to char boundaries (or document it as resume-only) and amend the TokenBatch clip doc in token.rs to the snapped-range contract; the PRD 050 section 4 and section 9 amendment texts proposed in the W34 note are still pending.
2. W35-L2: decide the production surfacing point for pack warnings (host tracing subscriber vs an app drain/Notice event). Library-level F4 is closed; only the shipped composition remains silent, and only for custom packs.
3. Keep o3-style same-run comparative proofs (HEAD margin 1.859ms) over absolute timing bounds; keep o2 and the app viewport test labelled as guards, since neither can be red on pre-W30 code.
4. Brief expectation drift for the record: workspace 724 (not 713) because W31-fix-app merged at 22:17 during this audit; re-audit baselines should pin the SHA, not the branch name.

Probes: research/probes/w35-review-syntax-ws-search/probe/ (cargo build --release with the brief env, modes per main.rs usage, zero code comments), merge diff in diffs/diff-c90fa1e.patch, all logs in logs/. Scratch worktrees removed; W29 probe Cargo.lock side-effects from the README runs were restored.
