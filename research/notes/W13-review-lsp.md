# W13-review-lsp — re-check `scode-lsp` after the W12 fix wave

| | |
|---|---|
| Status | **CHANGES NEEDED** — 0 critical / 0 high / 1 medium / 1 low (all 4 W11 findings verified as scoped; 1 medium + 1 low residual below) |
| Owner | W13-review-lsp agent |
| Last updated | 2026-12-15 |
| Depends on | `research/notes/W11-review-lsp.md`, `research/notes/W12-fix-lsp.md`, `docs/prd/060-lsp.md`, `docs/adr/0004-lsp.md`, `specs/tla/LspSync.tla`, `docs/prd/110-security.md` |
| Method | Read crate src/tests/benches + W11/W12/PRD/ADR/TLA; `TMPDIR=$HOME/cache/tmp` in every shell (+brief PATH/`CARGO_TARGET_DIR`); checks below; scratch release fuzz >300 s under `$HOME/cache/w11-lsp` (deleted after); Divan ×2 (load ~9–13). Read-only on code. |

## Task 1 — W11→W12 fix verification (finding -> verdict)
| Finding | Verdict | Evidence (current code + regression test) |
|---|---|---|
| M1 MED flush timer never terminates | VERIFIED (predicate) | `any_pending` requires `!pending.is_empty()` (`sync.rs:544-549`, Full placeholders live in `pending`); test `sync.rs:1221` asserts false@0-pending/true queued/false after commit/Full-placeholder both ways (sensitive pre-fix). Flushable termination probe-verified (ctxt 1–2/2 s control/after-close). Unflushable spin = new M1 below. |
| M2 MED adjacent-edit CRLF divergence | VERIFIED | Adjacent Incremental edits coalesced before descending conversion; mirror + server share `source_edits` (`sync.rs:343-373`); test `sync.rs:1267` independent sequential oracle, both encodings, asserts coalesced count. Fuzz harsh-adjacent 0 failures (W11: 181 eps). Disjoint path stays zero-copy. |
| L1 LOW cross-op uri reuse | VERIFIED as scoped (variant residual = L1 below) | `claim_plan_uri` (`features.rs:708`, calls `:743,795,800-801,810`, rename both sides + self-rename rejected); test `features.rs:1459` 5 cases E_CONFLICT + store unchanged. Identical-string plan fuzz silent=0. |
| L2 LOW locations always UTF-16 | VERIFIED | definition/references closures capture negotiated `enc` (`client.rs:1653,1706`); `inner_locations(...,enc)` (`:2012`) decodes with it (`:2101`); no other hardcoded-Utf16 location decode (grep). Integration `tests/integration.rs:1269`: utf-8 bytes 4..5 -> exact LineCol 2..3, def+refs (pre-fix dropped). |

Deferred judgement (W12 owner items) — holds for all: `uri_index` insert/remove not atomic vs `docs` (`sync.rs:264,609`) but client open/close hold `flush_lock` (`client.rs:939,1047`), no production race shown; `rename_file` check-then-rename TOCTOU still present (`client.rs:2180-2191`, needs renameat2 NOREPLACE); mixed-encoding forget/reopen (`client.rs:522-528`, exercised correct) needs per-server didChange conversion; DocCoords-outside-lock opt deferred (bench below, scan/apply-dominated).

## Findings (residuals of the fix wave)
| # | Sev | Finding + reproducer + fix |
|---|---|---|
| M1 | MEDIUM | Flush timer spins at ~1 ms forever when pending is unflushable (W11 M1 residual; flushable path fixed). Overdue pending -> `next_flush_delay`=0 (`sync.rs:557-585`) -> sleep `max(1ms)` -> flush (peek-clone) -> `any_pending` true -> repeat (`client.rs:1002-1032`); at the 30 s cap it re-arms unconditionally while pending remains. Trigger: one edit on a doc with no Ready server (no recipe for the language, server gave up after crashes, queue-full). Repro (empty-recipes Client probe): all-task ctxt switches **932/2 s** with pending vs 1–2 control/after-close, and **924/2 s at t>32 s** (past the cap re-arm). Each iteration peek-clones pending (Full kind: whole text, `sync.rs:466-478`) under `flush_lock`, contending typing edits. Fix: floor the timer sleep at the debounce (or no-progress backoff: if a flush commits 0, sleep debounce·2^n capped) and don't deadline-rearm on `any_pending` alone without progress — re-arm comes from `did_change`, plus a flush kick in `on_ready` (`client.rs:230`). |
| L1 | LOW | Cross-op claim compares raw URI strings (`features.rs:708-716`) while execution canonicalizes (`canonical_inside_uri` `:489`; `uri_to_path` `:525` percent-decodes; localhost/dot-seg/double-slash collapse to one path). Repro (real-FS `ClientFileOps` probe): `[Rename a->b, Edit variant(a)]` and `[Delete a, Edit variant(a)]` execute Ok silently for percent-`%61`, `./`, `localhost` and double-slash forms (8/8; identical string correctly PLAN-ERR E_CONFLICT) — both files changed / deleted file recreated vs sequential Err+unchanged. MemoryFileOps unaffected (raw-string keys); production `Client::execute_plan` (`client.rs:1987`) is the exposed path. Fix: claim the canonical `PathBuf` from `policy.canonical_inside_uri` (canonicalize before claiming; rename claims both sides). |

## Fuzz (scratch release crate + Python mock, >300 s total; every W11-failed category now 0)
| Category | Result |
|---|---|
| Sequential didChange oracle 60 s (harsh-adjacent CR/LF pieces, both encodings, flush every 1/2/3/5 deltas) | 2,375,460 eps / 8,309,409 deltas / 4,845,256 flush batches: **0 failures** (W11 harsh: 181) |
| Flush race 60 s (writer + 2 flushers; peek+apply+commit serialized per client `flush_lock` contract, writer free) | 187,581 eps / 1,874,794 deltas: **0 divergences, 0 range-fails, 0 panics** (F1 class ✓) |
| Server ranges 40 s (mirrored + unmirrored diagnostics) | 99,766,200 cases: kept 158,999, **0 invalid kept, 0 panics**; 9,976,620 diag params: unmirrored kept **0**, diag_invalid **0** (F7 ✓) |
| Header/preamble floods 40 s | 535,145 streams: ok 59,594 / oversized 59,446 / malformed 356,412 / io 59,659 / eof 34; **0 timeouts, 0 panics**, max single alloc 8,192 B |
| execute_plan differential 60 s (+35 s confirm run) | 1,511,020 trials (Memory, identical-string uris): ok_both 187,107 / plan_err_seq_ok 28,308 / seq_err_atomic_ok 1,295,605; **silent=0, mismatch=0, atomic_breaks=0**. Generator excludes same-start ambiguous edit pairs (ordering is plan-defined there); atomicity held throughout |
| Concurrent start/lazy bursts | 16 concurrent opens -> **1 initialize frame**, 16/16 completions Ok (F3 ✓) |
| didOpen ordering multi-server + restart | 3 rounds × 2 servers (slow primary, one nocaps-primary round) + crash-restart leg: 10 relevant frames, **0 violations**; crash leg 2 initializes, didOpen before completion after restart (F4/F5 ✓) |
| Cancel races | 120 rounds vs 60 ms mock: ok 34 / cancelled 86 / other 0 / timeouts 0; final completion Ok(1) |
| Debounce ordering | 5 typing bursts: exactly 1 didChange each, 61–66 ms after last edit |
| Targeted probes | execute_plan binary/existing (real FS) 5/5: create-over-binary, rename-onto-binary, delete-binary, edit-binary all Err with files byte-identical; control Ok. Invalid deltas 5/5 Err + mirror/rev unchanged (inverted/adjacent-inverted/overlap/OOB E_PARSE, bad-len E_CONFLICT), valid control Ok. Variant-URI = L1 above; timer spin = M1 above |

## Benches (Divan median ×2 runs, load ~12; vs W12 after-table)
| Bench | Mine (run2) | W12 after | Δ |
|---|---|---|---|
| client_overhead | 850.7 ns | 880.7 ns | −3% |
| diagnostics_batch_5k | 2.956 ms | 3.175 ms | −7% |
| diagnostics_snapshot_deep_clone_5k | 317.2 µs | 216.2 µs | **+47% flagged** |
| diagnostics_snapshot_shared_5k | 108 ns | 73.9 ns | **+46% flagged** |
| diagnostics_typed_route_5k | 3.06 ms | 3.269 ms | −6% |
| diagnostics_value_route_5k | 27.87 ms | 30.69 ms | −9% |
| did_change_1mb_insert | 465 µs | 460.6 µs | +1% |
| flush_peek_clone_100×200 | 555.9 µs | 551.4 µs | +1% |
| position_batch_5k | 20.34 µs | 20.71 µs | −2% |

Flagged two are load noise, not regressions: both paths untouched since W9/W10 (snapshot code in `server.rs`; the W12 diff touched only sync/features/client lines above), run1 was likewise elevated (365 µs / 119 ns at load 13), and run2 fastest samples (209.9 µs; 96 ns) ≈ W12-before values (229.4 µs; 76 ns at ns scale). Every touched path moved ≤2%, far under the 20% flag threshold.

## Checks
`cargo test -p scode-lsp` **53 unit + 3 frame_caps + 33 integration pass, 1 ignored**; `--ignored` real rust-analyzer pass (7.1 s); clippy `--all-targets -D warnings` clean; 5× `--test-threads=32` all green. Workspace **542 passed / 0 failed / 3 ignored** (matches brief prediction at this HEAD). TLC all five specs "No error has been found". No public API change in W12 (`claim_plan_uri`/`inner_locations` private, coalescing internal); `LspSync.tla` unchanged.

## Ranked remaining optimizations (measured where noted)
1. Timer no-progress backoff (M1 fix above; measured spin 932 ctxt/2 s -> floor at debounce is est. ≤13 wakeups/s). 2. Canonical-path claim in `plan_workspace_edit` (L1 fix; HashSet for touched set est. unverified O(n²)->O(n) on very large rename plans). 3. DocCoords rebuild outside the docs lock (deferred opt5; `did_change_1mb` 465 µs scan/apply-dominated, est. unverified). Do NOT retry drain-flush: W10 measured take+commit 1,093 µs vs peek 552 µs.

## Owner notes
- ADR-0004/PRD060/LspSync amendment texts drafted in W12-fix-lsp (items 1–7) still unapplied at HEAD (ADR still names async-lsp as the framework; `lib.rs:22-29` documents its removal; `LspSync.tla` still version-only, no `serverText=mirrorTextAt(serverVersion)` invariant). Apply them.
- Uncounted, unprobed (no severity assigned): (a) `DocumentSync` concurrent peekers must serialize peek+apply+commit — a naive unserialized oracle diverged in 49/8,363 short-run episodes because flattened batches duplicate; the sole production caller serializes under `flush_lock` (`client.rs:493`), so document that contract on `flush_due`. (b) Feature `*_pending` picks server+encoding, then `issue()` re-picks (`client.rs:1455-1478` vs `1195-1230`) — pre-existing for all features; a crash/restart to a different-encoding server between picks could mis-decode, no deterministic repro found.
- Deferred items from Task 1 (rename TOCTOU, `uri_index` atomicity, mixed-encoding churn) remain open as judged there.