# W11-review-lsp — re-check `scode-lsp` after the W10 fix wave

| | |
|---|---|
| Status | **CHANGES NEEDED** — 0 critical / 0 high / 2 medium / 2 low (4 new findings; all 9 W9 findings verified as scoped) |
| Owner | W11-review-lsp agent |
| Last updated | 2026-12-14 |
| Depends on | `research/notes/W9-review-lsp.md`, `research/notes/W10-fix-lsp.md`, `docs/prd/060-lsp.md`, `docs/adr/0004-lsp.md`, `specs/tla/LspSync.tla`, `docs/prd/110-security.md` |
| Method | Read crate src/tests/benches + W9/W10/PRD/ADR/TLA; `cargo test -p scode-lsp` 50+3+32 pass, `--ignored` RA pass (4.65 s), clippy `-D warnings` clean, 5× `--test-threads=32` green, workspace 514 pass/0 fail/3 ignored, TLC 5/5 green; scratch fuzz >300 s under `$HOME/cache/w11-lsp` (deleted); Divan ×1 (load avg 3.2). Every shell: `TMPDIR=$HOME/cache/tmp` + brief env. Read-only on code. |

## Task 1 — W9→W10 fix verification (finding -> verdict)
| Finding | Verdict | Evidence (current code + regression test) |
|---|---|---|
| F1 HIGH flush race | VERIFIED | Version-tagged prefix commit `sync.rs:147,471`, flush mutex `client.rs:125,494,989`; tests `sync.rs:1105,1162` assert only peeked prefix dropped + sequential-oracle equality (pre-fix commit required `pending_version==version`, cf. diff of b72ab60, so tests are sensitive). Residual adjacent-edit case = M2 below (different mechanism). |
| F2 HIGH binary execute | VERIFIED | NotFound-only snapshot `features.rs:953`, applied-only rollback `features.rs:835`, `create_new` `client.rs:2167`, rename-refuse `client.rs:2181` + Memory `features.rs:416`; integration `tests/integration.rs:874` asserts binary byte-identical real-FS (unit stub `features.rs:1518` proves only rollback half — stub returns NotFound — but integration covers propagation). My targeted FS cases 10/10 pass. |
| F3 MED double spawn | VERIFIED | `start_lock`+Ready recheck `server.rs:682,799`, lazy CAS `client.rs:138,155`; test `integration.rs:930` (1 initialize frame, both Ok, Ready). My burst: 16 concurrent starts → 1 process/1 initialize; 24-thread lazy-open ×3 → 1/1. |
| F4 MED multi-server didOpen | VERIFIED | `opened_on` `client.rs:131`, ensure-before-feature/change `client.rs:318,1271,498`; tests `integration.rs:984,803`. My ordering fuzz: 95 relevant frames, 0 before-didOpen violations. |
| F5 MED restart reopen | VERIFIED | Hooks retained `server.rs:1004`, forget+reopen in on_ready `client.rs:231`; test `integration.rs:1081` (didOpen 1→2 after shutdown+restart, completion Ok). |
| F6 MED didOpen queue-full | VERIFIED | Marked open only post-enqueue `client.rs:318-362`, retry-before-didChange `client.rs:401`; test `integration.rs:1123` (paused mock, queue-full, didOpen precedes didChange). |
| F7 LOW unmirrored ranges | VERIFIED (bounds) | Diagnostics/hover/formatting drop unmirrored (`features.rs:96ff`, `client.rs:1771ff`); locations disk-resolve `client.rs:2065ff`; tests `features.rs:1542`, `integration.rs:1242`. My ranges fuzz: unmirrored kept 0/122M. Encoding sub-bug in locations = L2. |
| F8 LOW definition abort | VERIFIED | Skip+count per location `client.rs:2075ff` (warn); tests `integration.rs:1242` (2 valid kept) + `:490` updated contract. |
| F9 LOW dup/overlap plan | VERIFIED (as scoped) | Duplicate Text uris `features.rs:730`, overlap `features.rs:746`; test `features.rs:1394`. Cross-op uri reuse residual = L1. |
Deferred: no W10 finding deferred (1 optimization deferred — DocCoords-rebuild-outside-lock; deferral holds: `did_change_1mb_insert` 475 µs dominated by scan+apply, no correctness issue; opt2 drain-revert measurement consistent with `flush_peek_clone` 612 µs today). Capture-rev opt verified (`client.rs:1431` + wrappers, test `integration.rs:1269` passes). |

## Findings (new code / residuals)
| # | Sev | Finding + reproducer + fix |
|---|---|---|
| M1 | MED | Flush timer never terminates (W10 regression): `any_pending` ignores pending (`sync.rs:518-522`, doc says "queued changes") so timer loop+reschedule (`client.rs:1024,1030-1032`) is always "more" while any enabled doc is open — perpetual ~debounce wakeups + flush-lock churn, and the Arc-holding task chain retains `ClientInner`/docs after `Client` drop until runtime death. Repro (probe): `any_pending_zero_pending=true pending_count=0` (also after commit) while `next_flush_delay=None`. Fix: restore `!st.pending.is_empty()` in `any_pending` (Full placeholders live in `pending`, `sync.rs:369ff`, so Full stays covered). |
| M2 | MED | Adjacent edits at a line-break boundary silently diverge the server mirror: descending conversion (`sync.rs:334`) assumes pre-edit line indices survive evolving-text CRLF merges. Legal input (`validate_edits` allows adjacent spans, `scode-proto/src/edit.rs:428`); sync never coalesces. Repro (deterministic probe): pre `"Zé\rX"`, edits `[1-3→"Y"],[3-3→"\nQ"]` (Utf8) → mirror `"ZY\nQX"`, server `"ZYQX"` (inserted `\n` swallowed by merged `\r\n`). Fuzz: harsh-adjacent 181 episodes failed vs coalesced variant 0/162,357. Fix: coalesce adjacent edits in `did_change` before conversion (proto `coalesce_edits`) + regression test with this case. |
| L1 | LOW | Plan accepts same uri in multiple op kinds (only dup-Text rejected, `features.rs:730`; phase-1 snapshots all from pre-plan state, `features.rs:877`). Repro (MemoryFileOps probe): `[Rename a→b, Edit a]` exec Ok, final `a="HELLO", b="hello"` (sequential: Err, unchanged); `[Delete a, Edit a]` likewise Ok/recreated. Random differential: 7/600 silent. Fix: reject any uri touched by >1 op at plan time (rename counts both sides). |
| L2 | LOW | Definition/references locations always decoded as UTF-16 (`client.rs:2101`), ignoring negotiated encoding captured for the request (`client.rs:1653,1706`). Repro (mock probe, utf-8 server): location into `"ééx\n"` at utf-8 bytes 4..5 → `Ok([])` (dropped); expected one location col_utf16 2..3. Fix: thread the chosen server's `enc` into `inner_locations`. |

## Fuzz (scratch release crate + Python mock, >300 s total; W9-failed categories now 0 except M2 mechanism)
| Category | Result |
|---|---|
| Sequential didChange oracle 60 s | 324,714 eps / 4,526,050 deltas / 8,274,894 changes: coalesced-mode **0 failures** (162,357 eps); harsh-adjacent-mode 181 eps (206 events) = M2. Non-adjacent W9 must-be-0 holds. |
| Flush race writer+2 flushers 75 s | 45,290 eps / 4,088,371 deltas: **0 divergences, 0 range-fails, 0 panics** (F1 class ✓). |
| Server ranges 60 s | 122,278,000 cases: mirrored kept 503,645 with **0 invalid kept**; unmirrored kept **0** (F7 ✓). |
| Header/preamble floods 60 s | 511,500 streams: 0 panics, 0 single-alloc >8 MiB; ok 115,849 / malformed 279,132 / oversized 58,282 / io 58,237. |
| Concurrent start/lazy bursts | 24-thread opens ×3: 1 process/1 initialize each; direct start ×16: 16 Ok, 1 process/1 initialize, Ready (F3 ✓). |
| didOpen ordering multi-server+restart | 6 runs ×60 seeded rounds (slow nocaps primary + normal secondary, shutdown+restart mid-run): 95 relevant frames, **0 ordering violations**, 0 completions to nocaps primary (F4/F5 ✓). |
| Cancel races | 120 rounds vs 60 ms-delay mock: ok 71 / cancelled 49 / other 0 / timeouts 0, final completion Ok(1). |
| Debounce ordering | Sync 30 cases 0 failures; client 5 typing bursts: exactly 1 didChange each, 62–71 ms after last edit. |
| execute_plan binary/existing+random | Targeted binary/existing/rollback 10/10 pass; random 600: ok 554, plan-err 27, conservative-reject-sequential-ok 12, silent 7 (=L1), atomic-break **0** (F2/F9 ✓ as scoped). |
| Probes | M1 `any_pending=true`@0 pending; M2 minimal above; L2 `Ok([])` vs col 2..3; shutdown-vs-start race → final `Stopped` (no repro, no finding); clean-shutdown lazy respawn initializes=2, didopens=3 ✓. |

## Benches (Divan median, load 3.2; vs W10 after-table — no regression >20%)
| Bench | Mine | W10 after | Δ |
|---|---|---|---|
| client_overhead | 830.7 ns | 840.7 ns | −1% |
| diagnostics_batch_5k | 2.894 ms | 3.065 ms | −6% |
| diagnostics_typed_route_5k | 3.036 ms | 4.12 ms (W10 load-flagged; range 3.08–4.12) | −26% vs final, −8% vs pre 3.311 |
| diagnostics_value_route_5k | 32.77 ms | 31.33 ms | +5% |
| snapshot deep_clone_5k / shared | 208.7 µs / 73.6 ns | 345.6/205.8 µs / 103.7 ns | within range / −29% |
| position_batch_5k | 19.23 µs | 19.33 µs | ~0 |
| did_change_1mb_insert | 475.5 µs | 444.3 µs | +7% |
| flush_peek_clone_100×200 | 611.7 µs | 552.4 µs (W10 opt2 peek) | +11% |

## Checks
`cargo test -p scode-lsp` 50 unit + 3 frame_caps + 32 integration pass; `--ignored` RA pass 4.65 s; clippy clean; 5×32-thread all green. Workspace **514 passed / 0 failed / 3 ignored** (matches brief prediction at this HEAD). TLC: DocSync/ExtRpc/LspSync/SaveWatch/SearchCancel all "No error has been found".

## Ranked remaining optimizations (measured where noted)
1. Coalesce adjacent edits in `did_change` (M2 fix; fuzz-measured: eliminates all 181 harsh-episode failures, est. perf-neutral). 2. Restore pending check in `any_pending` (M1; removes perpetual timer — measured by probe/code). 3. Thread encoding into `inner_locations` (L2; measured drop→correct). 4. Reject cross-op uri reuse in plans (L1; trivial). 5. DocCoords rebuild outside docs lock (W10-deferred; `did_change_1mb` 475 µs — est. unverified, needs clone+retry design). Do NOT retry drain-flush: W10 measured take+commit 1,093 µs vs peek 552 µs.

## Owner notes
- ADR-0004/PRD060 amendment texts drafted in W10-fix-lsp (items 1–7) still unapplied at HEAD (ADR still names async-lsp; `lib.rs:22-29` documents its removal). Apply them; `LspSync.tla` is still version-only (no `serverText=mirrorTextAt(serverVersion)` invariant) — M2 shows even the text invariant needs the adjacent-edit clause once amended.
- Inspection-only, unprobed (no severity assigned): `uri_index` insert/remove not atomic with `docs` (`sync.rs:260,565`) — client open/close are flush-lock-serialized and the per-server gate prevents wire duplicates, but direct `DocumentSync` close/reopen races could lose a commit mapping; `ClientFileOps::rename_file` check-then-rename TOCTOU (`client.rs:2181`, unix rename overwrites if target appears between check and rename; needs no-replace rename syscall to close fully).
- Mixed-encoding server pairs churn: flush forgets a secondary whose encoding ≠ primary sync encoding (`client.rs:524`) without marking `open_wanted`, so it reopens at next feature — correct (atomic ensure+send) but a didOpen per feature/flush cycle; consider per-server encoding conversion for didChange fan-out later.