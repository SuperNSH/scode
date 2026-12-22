# W15-review-lsp — re-check `scode-lsp` after the W14 fix wave

| | |
|---|---|
| Status | **PASS** — 0 critical / 0 high / 0 medium / 2 low |
| Owner | W15-review-lsp agent |
| Last updated | 2026-12-15 |
| Depends on | `research/notes/W13-review-lsp.md`, `research/notes/W14-fix-lsp.md`, `docs/prd/060-lsp.md`, `docs/adr/0004-lsp.md`, `specs/tla/LspSync.tla`, `docs/prd/110-security.md` |
| Method | c65e61f diff + crate src/tests/benches read; `TMPDIR=$HOME/cache/tmp` (+brief PATH/`CARGO_TARGET_DIR`) in every shell; scratch release fuzz 337 s full run + 92 s G/I rerun under `$HOME/cache/w11-lsp` (deleted after); Divan ×2, load ~16–19 falling to ~5. Read-only on code. Fresh-eyes scope = W14 lsp wave (c65e61f: client/sync/features); later app-wave lsp changes covered by suite runs only. |

## Task 1 — W13→W14 fix verification (finding -> verdict)
| Finding | Verdict | Evidence (current code + regression test) |
|---|---|---|
| M1 MED flush timer spins on unflushable pending | VERIFIED (debounce>0; zero-debounce residual = L1 below) | `next_flush_delay` overdue reports debounce (`sync.rs:567,592`); `flush_timer_sleep` floors overdue + debounce·2^n cap 16× (`client.rs:698`); timer tracks progress via `total_pending` (`client.rs:454`) + `did_change_seq` bump (`client.rs:1071`), deadline re-arm needs progress/new work (`client.rs:728,1092`), `on_ready` kick (`client.rs:291`). Tests exact-value & non-tautological: `sync.rs:1312` (30 ms floor), `client.rs:2569` (75/150/300/1200 ms backoff table), `client.rs:2608` (rearm truth table) — all fail by construction on pre-fix semantics. End-to-end: fuzz J ctxt switches 1/2 s (W13 probe: 932). |
| L1 LOW cross-op claim raw URI strings | VERIFIED | `claim_plan_path` HashSet of canonical `PathBuf` (`features.rs:734`), claimed from `canonical_inside_uri` (`features.rs:771,823,828-829,838`; rename both sides) — same canonicalization execution applies (`features.rs:938,989,1008-1009,1035`). Test `features.rs:1574`: percent-`%61`, `./`, `localhost`, double-slash × [Rename a→b, Edit variant(a)] + [Delete a, Edit variant(a)] + variant self-rename, all E_CONFLICT at plan time. Fuzz I rerun: silent=0 / 86,870 (W13-failed category now 0). |
| (W13 doc note) flush peek serialization contract | VERIFIED | Doc on `flush_due` (`sync.rs:433`): callers must serialize peek+send+commit; client does under `flush_lock`. Fuzz B honours it with writer unserialized: 0 divergences. |
| DEFERRED items (W12/W13) | HOLD (all) | `rename_file` still check-then-rename (`client.rs:2466-2471`, needs NOREPLACE); `uri_index` insert/remove non-atomic vs docs (`sync.rs:264,637,655`) but client open/close hold `flush_lock` (`client.rs:1016,1165`), no prod race shown; mixed-encoding single sync encoding, differing server invalidated (`client.rs:544-550`); feature enc re-pick pattern unchanged (`client.rs:1637-1638` ff.), still no deterministic repro; DocCoords-outside-lock opt still open (not correctness). |

## Findings (2 LOW; nothing critical/high/medium)
| # | Sev | Finding + reproducer + fix |
|---|---|---|
| L1 | LOW | `next_flush_delay` still returns `Some(0)` when `debounce=0` (`sync.rs:590-593`: overdue delay := `config.debounce`), contradicting its "never zero" doc (`sync.rs:561-566`). Probe (scratch bin, this review): debounce=0 ms → overdue `Some(0ns)`; debounce=30 ms → `Some(30ms)`. Sole production caller is immune (`flush_timer_sleep` floors `Some(0)` to 1 ms, `client.rs:698`), so impact is direct-API users only. Fix: `delay = self.config.debounce.max(Duration::from_millis(1))` + zero-debounce case in `sync.rs:1312` test. |
| L2 | LOW | No end-to-end async regression test for the rewritten timer loop (`client.rs:1092`) or the `on_ready` flush kick (`client.rs:291`): coverage is helper-only (`client.rs:2569,2608` pure functions; W14 method concedes stub-semantics proof). Loop-level races (seq snapshot placement, rearm interleavings) and the kick path would survive a helper-preserving break. This review's fuzz J/F cover them externally (J: 1 ctxt/2 s + 3 post-deadline; F: ordering incl. restart didOpen). Fix: integration test — slow_init server (ready ~1.2 s), edit while no Ready server, assert didChange arrives after `on_ready` with no further edit/flush call (kick observability); keep helper tests for stop/backoff arithmetic. |

## Fuzz (scratch release crate + Python-free mock via binary-as-mock; 337 s + 92 s rerun; W13-failed categories = 0)
| Category | Result |
|---|---|
| A Sequential didChange oracle 60 s (harsh CR/LF/multibyte pieces, both encodings, Incremental+Full, flush every 1/2/3/5) | 162,762 episodes / 6,421,939 deltas / 2,714,353 batches: **0 failures, 0 zero-delay violations** (2 checks/delta) |
| B Flush race 45 s (writer + 2 flushers, peek+apply+commit serialized, writer free) | 12,992 episodes / 3,248,000 deltas / 1,610,129 batches: **0 divergences, 0 range-fails** (F1 class ✓) |
| C Server ranges 30 s (mirrored + unmirrored coords, both encodings, u32::MAX/huge/surrogate cols) | 114,640,000 cases: kept 107,364, **0 invalid kept, 0 panics** |
| D Header/preamble floods 30 s | 86,400 streams: frames_ok 26,299 / eof 12,516 / malformed 54,208 / oversized 1,831 / io 17,845; **0 timeouts, 0 panics**, max body 12 B |
| J Timer spin end-to-end (empty-recipes Client, edit, sample /proc ctxt switches) | t=1→3 s: **1 switch**; post-30 s-deadline window t=33→35 s: **3 switches**; mirror intact, no-server flush Ok(0) (W13 pre-fix probe: 932 / 2 s and 924 / 2 s past cap) |
| E Concurrent bursts | Supervisor: 29 rounds × 16 concurrent `start()` = 464 Ok, 29 initialize frames (1/round). Client lazy: 16 concurrent opens → 16 Ok, **1 initialize** |
| F didOpen ordering multi-server + restart | 4 checks, **0 violations**: slow-primary didOpen<didChange, secondary never gets didChange pre-didOpen; nocaps-primary completion routed only to capable server after its didOpen; crash_on_change restart: 2 initializes, 2nd didOpen after 2nd initialize, rev preserved |
| G Cancel races 30 s (rerun; `delay_completion_50` mock) | 528 rounds: ok 3 (controls) / cancelled 525 / other 0 / timeouts 0; final completion Ok, live_handles 0 |
| H Debounce ordering | 6/6 typing bursts: exactly 1 didChange frame each, observed ≥60 ms and ≤2 s after last edit (debounce 75 ms) |
| I execute_plan differential 60 s (rerun; real FS via ClientFileOps, 4 files × 5 URI spellings, 1–4 ops) | 86,870 trials: ok_both 10,837 / plan_err_seq_ok 2,149 / plan_err_seq_err 50,928 / exec_err 22,956; **silent=0, mismatch=0, atomic_breaks=0** (binary/existing targets included; unchanged-on-Err held throughout) |

First full-run G/I artifacts were harness bugs, not product failures, and were fixed + rerun: I drew the versioned/unversioned choice per materialization (plan vs sequential saw different ops → false silent=1,402); G used the 500 ms mock whose serial backlog starved the final completion (live_handles was 0). Rerun numbers above.

## Benches (Divan ×2, load ~16–19; vs W14 after-table; touched paths = sync/features/client timer)
| Bench | Mine run2 median (fastest) | W14 after median (fastest) | Δ median / fastest |
|---|---|---|---|
| client_overhead_encode_decode_mock_reply | 870.7 ns (810.7 ns) | 850.7 ns (800.7 ns) | +2% / +1% |
| diagnostics_batch_5k | 3.301 ms (2.994 ms) | 3.084 ms (2.806 ms) | +7% / +7% |
| diagnostics_snapshot_deep_clone_5k | 222.6 µs (204.2 µs) | 217.2 µs (209.1 µs) | +2% / −2% |
| diagnostics_snapshot_shared_5k | 108.9 ns (76.71 ns) | 73.56 ns (71.68 ns) | **+48% flagged** / +7% |
| diagnostics_typed_route_5k | 3.641 ms (3.100 ms) | 6.67 ms (3.059 ms) | −45% / +1% |
| diagnostics_value_route_5k | 34.63 ms (21.86 ms) | 76.47 ms (19.92 ms) | −55% / +10% |
| did_change_1mb_insert | 718.7 µs (486.2 µs) | 516.5 µs (454.8 µs) | **+39% flagged** / +7% |
| flush_peek_clone_100docs_x200 | 640.8 µs (559.1 µs) | 599.5 µs (559.2 µs) | +7% / 0% |
| position_batch_5k | 20.1 µs (19.93 µs) | 21.11 µs (21.01 µs) | −5% / −5% |

No regression >20% on fastest samples (the comparable statistic at this load). Flagged medians are spike noise: shared_5k is ns-scale with an 86 µs slowest sample; did_change run1 median was 536 µs (+4%) same binary/load class. Touched bench paths call sync directly (client timer loop not exercised); `flush_due` body unchanged in W14 (doc only). Run1 medians in fuzz log range.

## Checks
`scode-lsp`: **58 unit + 3 frame_caps + 33 integration pass, 1 ignored**; 5× `--test-threads=32` all green; clippy `--all-targets -D warnings` clean. `--ignored` real rust-analyzer: **flaky on its 3 s wall budget under load** (3.61 s fail; 1 pass / 2 further isolated reruns) — pre-existing, also seen in W14; not a W14-wave change. Workspace: **587 passed / 0 failed / 4 ignored**. TLC all five specs "No error has been found". No public signature change in W14; visible semantics changes: `next_flush_delay` overdue 0→debounce (documented `sync.rs`), claim error text uri→path and canonical-before-overlap error precedence for multi-fault Text ops (`features.rs:771` before overlap check) — undocumented, minor, uncounted. `LspSync.tla` unchanged by W14.

## Ranked remaining optimizations (measured where noted)
1. Wake the flush timer on `on_ready`/new edit during backoff sleep instead of no-op `schedule_flush_timer` when active (`client.rs:1092`): not-yet-due pending can overshoot its debounce by up to the backoff cap (1.2 s at 75 ms debounce; bounded, self-heals, est. unverified). 2. DocCoords rebuild outside docs lock (deferred opt; `did_change_1mb` fastest 486 µs is scan/apply-dominated, est. unverified). Do NOT retry drain-flush (W10: 1,093 µs vs peek 552 µs).

## Owner notes
- Apply the still-unapplied doc amendments (texts in `research/notes/W14-fix-lsp.md` items 1–3): ADR-0004 still names async-lsp as framework (`docs/adr/0004-lsp.md:14`; `lib.rs:22-29` documents removal), PRD 060 §5 lacks the backoff/stop + `on_ready` kick text and §6/§7 still say "uri" where canonical path is meant, `LspSync.tla` still has no `serverText=mirrorTextAt(serverVersion)` invariant.
- Uncounted, unprobed (no severity): timer task holds `Arc<ClientInner>` until its 30 s deadline after Client drop (bounded; pre-existing shape); real_server 3 s budget flake above; L1-fix error-precedence change above.
- Deferred items (rename TOCTOU, `uri_index` atomicity, mixed-encoding churn, feature enc re-pick) remain open as judged in Task 1 — deferral reasons still hold at this HEAD.