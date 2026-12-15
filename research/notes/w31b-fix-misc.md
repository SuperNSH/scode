# w31b-fix-misc — measured opportunities X2b/X3/X12/X11/X1 (owner)

| | |
|---|---|
| Status | done (4 shipped, 0 reverted; X1 owner line only) |
| Owner | w31b-fix-misc (agent, opt/w31b-fix-misc) |
| Last updated | 2026-12-16 |
| Depends on | research/briefs/W31b-fix-misc.md, research/notes/w29-xcut.md, AGENTS.md |

Box loads: red runs load 2.8–4.6; after runs 1.1–3.9 (uptime per run in probe/harness logs). All numbers --release unless stated.

## Findings

| row | fix file:line | test file:line | red assertion on pre-fix code (quoted) | before -> after | guards run |
|---|---|---|---|---|---|
| X2b | fff_engine.rs:601 watch:false; :864 ensure; :907 start bridge; :1027 bridge loop | tests/w31b_perf.rs:80 (assert :101) | "settled-idle voluntary context switches over 5s after fff open+watch: 200 (bound 20)" | 200/5s (40/s tick) -> <=20/5s (pass; probe settled 1/s incl. probe thread, 0.0% CPU) | index --all-targets; watch_idle; w34 seam tests; ignored fff_stats test |
| X3 names | lib.rs:263, ignore_engine.rs:274/:398, fff_engine.rs:618/:659/:935, project.rs:417/:450 (Builder names <=15 chars) | w31b_perf.rs:167; scode-app/tests/w31b_x3.rs:38 | "ignore build thread never appeared as comm scode-idx-ignb" / "project installer thread never appeared as comm scode-app-inst" | absent -> present in /proc comm (both tests pass) | index+app suites; workspace watch.rs has no spawns (dep-named threads) |
| X3 watch err | already at HEAD project.rs:490 (failed -> RescanNeeded) | none new (see Disagreements) | n/a (already green at HEAD) | unchanged | app lifecycle/w16 tests pass in debug workspace run |
| X12 | types.rs:650 CancelSignal; features.rs:747 cancel_wait -> wait() | features.rs:2743 (assert :2777) | "voluntary context switches on cancel_wait thread over 2s idle window: 666 (bound 20)" | 666/2s -> <=20/2s (pass) | app features cancellation tests (w16/w18/w20) pass |
| X11 | scode-lsp/features.rs:98 by-value convert | scode-lsp/tests/w31b_x11.rs:39 (assert :85) | "allocs per 5k diagnostics convert: 15001 (bound 12000)" | 15001 -> 10001 convert-only; harness allocs/op 20004 -> 10004 | lsp --all-targets; convert unit tests (output identical assertions) |
| X1 owner | no code change (probe only) | research/probes/w31b-x1/ | n/a | see Harness/probe | probe 3 modes x2 runs |

## Harness before/after (cargo run --release -p scode-bench, >=2 runs p50)

| scenario | before (w29-xcut, load 5.1-6.7) | after (load 1.4-3.2) |
|---|---|---|
| lsp_diagnostics_5k | p50 3.24/3.33 ms, allocs/op 20004 | p50 3.11/3.02 ms, allocs/op 10004 |
| index_100k_warm | p50 312/262 ms | p50 321/300 ms, then 285 ms with eager bridge (parity) |
| quick_open_100k | p50 5.88/5.44 ms | p50 5.83/6.53 ms (parity) |

X1 probe (100k fixture, open_best+wait_ready+watch, 30 x 1s windows): warm runs settle 0.0% CPU / 1 voluntary/s from ~3 s after ready in default, halved-pool (set_full_parallel_indexing(false)) and nice -n 19 modes (identical ~225% 1 s burst + tail); one cold-cache run showed 37% for 15 s. No cadence knob exists in fff 0.12; std cannot set rayon thread priority.

## Fuzz / differential

No fuzz targets exist in the workspace (find *fuzz* = none) and specs/tla/tla2tools.jar is absent, so no >=60 s fuzz/TLA run was possible. Differential proptest suites in touched crates pass as part of crate suites (scorer vs reference subsequence, sync oracles, positions, features input_edits); PROPTEST_CASES=100000 attempt finished unchanged (0.63 s / 1.37 s lib test time).

## Verification (this branch)

- scode-lsp --all-targets release: pass. scode-index --all-targets release: pass (31 lib + integrations).
- scode-app --all-targets release: 1 failure w16_l4_search_after_close_fails_regression — identical failure on pristine HEAD (stash-verified, same panic); timing flake (200 ms sleep vs scan completion), passes in debug workspace run below.
- --ignored: scode-lsp real_server pass (1.41 s to first diagnostics); scode-app real_server pass (762 ms); scode-index rss_200k pass (42.9 MiB <= 80); index_integration fff_stats_bytes_refresh ignored test pass in 0.27 s (previously flaky-ignored).
- clippy --workspace --all-targets -D warnings: clean. fmt --check: clean.
- cargo test --workspace --no-fail-fast (debug): 729 passed, 0 failed, 5 ignored = HEAD 724 + 5 new (X2b, X3-index, X3-app, X11, X12).

## For the owner

1. docs/prd/100-performance.md:35 replace idle row with: | Idle CPU (after 5 s, index complete, warm cache) | 0.0% | 0.0% | 0.1% | merge | (background build burst measured <=3 s warm at 100k under load <=2.5; cold/loaded observed 15 s at 37% — qualifier required).
2. Root Cargo.toml:79 add "tracing" to tokio features to enable tokio::task::Builder names for scode-lsp/src/server.rs:1201 watchdog, :1247 stderr, :1298 writer, :1313 reader (compile error E0433 without it; root pin change is owner/orchestrator scope).
3. ADR-0010 follow-up: fff-search 0.12 watcher replaced scode-side (fork debouncer ticks 40/s idle; scode-index fff_engine.rs bridge blocks on recv, watch:false at :601). Re-audit on fff bump; w29-xcut section 4 item 9 (persisted index speed) unchanged.
4. X3 watch-error surfacing: already implemented (project.rs:490 failed -> RescanNeeded since W14/W18) — close that tracker sub-item, no PRD/ADR change.

## Disagreements, with evidence

- X12 scope deviation: brief lists features.rs only, but hub setters live in types.rs (cancel_for_docs) — a features.rs-only Notify would miss trust-revoke wakeups (W18/W20 tests). Minimal types.rs CancelSignal added; project.rs untouched for X12.
- X11 signature ripple: server.rs (version hoisted before move), lsp_bench.rs, scode-bench scenarios.rs call sites updated mechanically.
- X2b semantics delta: dispatch filter is now scode skipped-dir + root .gitignore/.ignore matcher (nested ignore files trigger rescan) vs fff IgnoreFilter; debounce 75 ms vs fff 50 ms bundled with the 75 ms coalescer. Create/remove/search freshness asserted in w31b X2b test.
- X3 lsp task names not shipped: gated on tokio tracing feature (owner item 2). All std::thread spawns in scoped files are named (test-only spawns in fff_engine tests included).
- code-comments skill: new code adds no comments except two why: lines for outside facts (fff fork tick; notify wake channel) plus docs required by deny(missing_docs); pre-existing repo comments left intact.
