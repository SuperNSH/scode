# W9-review-lsp — re-check `scode-lsp` after the W8 fix wave

| | |
|---|---|
| Status | **CHANGES NEEDED** — 0 critical / 2 high / 4 medium / 3 low (9 new findings; most W8 fixes verified) |
| Owner | W9-review-lsp agent |
| Last updated | 2026-12-14 |
| Depends on | `research/notes/W7-review-lsp.md`, `research/notes/W8-fix-lsp.md`, `research/notes/W3-review.md`, `docs/prd/060-lsp.md`, `docs/adr/0004-lsp.md`, `specs/tla/LspSync.tla`, `docs/prd/110-security.md` |
| Method | Read all crate src/tests/benches + prior reports/PRD/ADR/TLA; `cargo test -p scode-lsp` 43+3+25 pass, 5x `--test-threads=32` green, clippy `-D warnings` clean, ignored RA pass (1.507 s); scratch fuzz+probes under `$HOME/cache/w9-lsp` (deleted) 375 s + targeted mock probes; Divan x2; workspace 440 pass. Every shell: `TMPDIR=$HOME/cache/tmp` + brief env. Read-only on code. |

## Task 1 — W8 fix verification (finding -> verdict)
| Finding | Verdict | Evidence (current code + test sensitivity) |
|---|---|---|
| C1 CRIT multi-edit | VERIFIED | `sync.rs:312` descending per delta; minimal `sync.rs:715` + independent sequential oracle `:887` asserting server==mirror (W7 pre-fix divergence quoted in W8 report proves sensitivity); my fuzz 0 divergences. |
| H1 HIGH peek/commit | WEAK | `sync.rs:368` peek, `:429` commit, `client.rs:301` commits only enqueued; test `sync.rs:746` is sequential-only. Edit-during-flush race = F1 below. |
| H2 HIGH atomic execute | WEAK | `features.rs:830` two-phase+snapshot, rollback `:950`; test `:1168` stale-version + rollback meaningful. Binary-target flaw = F2, dup/overlap = F9. |
| H3 HIGH handle leak | VERIFIED | `router.rs:543` Pending Drop + `:493` finish runs cleanups once; `client.rs:1001` Weak live-handle cleanup; `router.rs:770` drop test + leak test queue-drain; cancel fuzz drained (live=0). |
| H4 HIGH header bound | VERIFIED | `transport.rs:43` bounded line, `:32-34` preamble caps, `:231` non-UTF8=Malformed; `server.rs:1113` stderr bounded; `frame_caps` counting-allocator tests meaningful. |
| M1 MED ranges | WEAK | Mirrored: `positions.rs:68` UTF-16 bounds-check, `features.rs:96` drop, `server.rs:1281` drop-count. Unmirrored ordered-only residual = F7. |
| M2 MED capability routing | WEAK | `client.rs:878` issue + `:912` first-with-capability; `server.rs:1445` false=absent; tests meaningful. Routed server may lack didOpen = F4. |
| M3 MED on_ready clobber | VERIFIED | `client.rs:207` primary-only; test `client.rs:1822` asserts non-primary params+pending untouched. |
| M4 MED watchdog | VERIFIED | `server.rs:1023` flag+state wait, `:949` failures reset only after Failed; unit `server.rs:1476` + integration `:709` meaningful. |
| M5 MED attach_self | VERIFIED | `server.rs:787` start(&Arc) passes clones (`:865`), attach legacy no-op `:1139`; integration `:633` reaches Ready without attach. |
| M6 MED lazy spawn | WEAK | `client.rs:143` ensure_started on first open/feature, Client::start spawns no servers; test `:675`. Concurrent-start race = F3; shutdown-respawn = F5. |
| M7 MED Client drop leak | VERIFIED | `client.rs:406` Drop -> `:272` begin_shutdown (catch_unwind spawn shutdown); test `:694` sees shutdown frame; load probe: child killed, no orphan mock after. |
| L1 LOW cancel double-release | VERIFIED | `server.rs:653` release only if `ReqQueue::cancel` removed entry; test `server.rs:1532`; cancel fuzz drained queue=0. |
| L2 LOW diag version reset | VERIFIED | `server.rs:257` max-preserved across None + floor at `:1288`; test `server.rs:1517` (v3 after v5+None dropped). |
| L3 LOW plan TOCTOU/bypass | WEAK | `features.rs:669` private ops + `:676` validated(); execute policy recheck `features.rs:830`; ClientFileOps canonical per-op `client.rs:1781,1789`. Undermined by F2. |
| L4 LOW wrapping ids | WEAK | `router.rs:631`/`server.rs:858` checked_add().unwrap_or(1): silently resets to 1 on u64 exhaustion (unreachable, comments honest); no feasible runtime test. |
| L5 LOW gated full_len | VERIFIED | `sync.rs:284` validates before commit in gated branch; test `:764` asserts no state change on bad length. |
| L6 LOW dead surface/env | VERIFIED | ServerEvent gone (`server.rs:88` comment); `transport.rs:184` next_frame_with_body used `server.rs:1184`; `server.rs:439` exact allowlist + test. |
| L7 LOW test quality | WEAK | Tautology replaced (`positions.rs:254` hard asserts); utf8 wire now asserts mock `position=0:7` (`integration.rs:609`, JSON-parsed not raw bytes); leak drains but bound still 32 MiB; `stale_apply` model still mirrors impl formula. |
| L8 LOW debounce | WEAK | `sync.rs:337` from-last-edit + `client.rs:711` timer; tests `sync.rs:784`/`integration.rs:757`. Timer is an F1 race source; worst flush latency ~2 windows (phase). |

## Findings (new code from the fix wave)
| # | Sev | Finding + reproducer + fix |
|---|---|---|
| F1 | HIGH | Peek/commit flush race corrupts server mirror (`sync.rs:368,429-434`; `client.rs:301,711` timer): commit requires `pending_version == peeked.version`, so an edit landing between peek and commit makes commit a no-op and the next flush re-sends already-enqueued edits; two peekers enqueue duplicates. Repro (deterministic): peek v1 applied to oracle, edit v2, late commit -> `server_version=1, pending=3`, next flush oracle `aXXXXYbZcYd` vs truth `aXXbcYdZ`; threaded fuzz 281/281 episodes diverged. Fix: Client flush mutex across peek+enqueue+commit and `did_change`; sync-level prefix commit (drop only peeked prefix, advance to peeked version; redesign Full placeholder per version). |
| F2 | HIGH | Execute-plan binary-target data loss (`features.rs:906,923,950`; `client.rs:1781,1789`): phase 1 treats ANY read error as missing (snapshot None) and rollback restores ALL snapshots, not just applied ops. Repro vs real ClientFileOps: rename onto existing invalid-UTF-8 `target.bin` overwrote it with `hello` (exec Ok); create on existing binary Err(Conflict) but rollback DELETED it. Fix: snapshot None only on NotFound (propagate other errors); rollback only applied snapshots; `create_new(true)`; rename refuses existing target. |
| F3 | MED | Concurrent `start()` double-spawns (`server.rs:787,793` Ready-only early return, no Starting guard; `client.rs:143` check-then-spawn): slow-init mock probe: 2 starts -> spawns=2, first start Err after 3 s init timeout, final state Degraded failures=1 (first's kill_child killed the healthy second child). Fix: lifecycle lock/CAS in start (waiters recheck Ready after acquiring); CAS flag in ensure_started. Burst-opening files at startup hits this via lazy spawn. |
| F4 | MED | Multi-server didOpen gap, M2+M3+M6 interaction (`client.rs:129` first-Ready, `:207` primary-only on_ready, `:878` capability routing, `:301` flush): no per-(doc,server) open tracking. Probes: (a) nocaps primary + capable secondary -> completion reached secondary with NO didOpen there; (b) slow primary (1.5 s init) -> didChange flushed to secondary with NO didOpen. Fix: track opened-on servers per doc; didOpen before first feature/change to a server; fan out didChange to all servers the doc is open on (or restrict routing to the opened server). |
| F5 | MED | Shutdown clears hooks, restart never reopens (`server.rs:994` hooks.clear in shutdown vs `client.rs:272` begin_shutdown already clears via `clear_hooks`): probe shutdown+`restart_server` -> Ready, initialize x2, didOpen count stays 1, completion routed to server that never reopened the doc (despite `client.rs:141` intending clean-shutdown respawn). Fix: don't clear in `ServerSupervisor::shutdown`, or Client retains HookSlots and reinstalls on restart/ensure_started. |
| F6 | MED | didOpen lost on queue-full, silently (`client.rs:691,238` `let _ = send_open_params`): probe with paused mock: 736 flush-ok / 864 queue-full errs, then open doc2 returned Ok but its first frame was didChange v2 — didOpen never sent, no retry. Fix: pending-open set retried in flush (mark opened only after successful enqueue, incl. on_ready reopen path): treat didOpen like H1 didChange. |
| F7 | LOW | Unmirrored ranges accepted ordered-only (`features.rs:113`, hover `client.rs:1422`, locations `:1728`): line/col `u32::MAX` kept when coords=None. Fuzz: 9,527,046 OOB kept (random garbage inputs); no panic in-crate, downstream Editor risk unmeasured. Fix: drop-with-count for unmirrored diagnostics too (or resolve coords from disk) instead of fabricating ranges. |
| F8 | LOW | Definition/references abort wholesale on one outside-root location (`client.rs:1716` `canonical_inside_uri(...)?` per location): garbage-mock probe -> `definition Err(Permission)`, all locations lost (M1 range garbage is dropped per-location instead). Fix: skip+count outside locations and continue, mirroring M1. |
| F9 | LOW | Plan validation accepts duplicate-uri Text ops + overlapping edits (`features.rs:707` plan, `:830` execute computes each from same snapshot): MemoryFileOps probes -> two Text ops same uri exec Ok with first silently lost (`hello WORLD`); overlapping `[0-5 X, 3-8 Y]` -> `Xj` Ok. Fix: reject duplicate Text uris and overlapping ranges at plan time (or chain phase-1 results per uri sequentially). |

## Fuzz (scratch crate, release; 375 s total + targeted probes)
| Category | Result |
|---|---|
| didChange sequential oracle (75 s) | 1,413,193 episodes / 4,241,263 deltas (multibyte, both encodings, >200-collapse sub-episodes): **0 divergences, 0 range-fails, 0 sync errors** (W7 phase C must-be-0 holds). |
| Server ranges (60 s) | 4,612,383 cases: mirrored kept 336,180 with **0 OOB/inverted kept**, direct conversion 0 OOB; unmirrored OOB kept 9,527,046 = F7. |
| Header/preamble floods (60 s) | 160,077 streams (4 MiB header lines, junk/blank preamble, >32 headers, non-UTF8, CL u64max/70MiB/-3/float/dup, chunk caps 8/64/8192): 0 panics, **0 alloc fails** (tracked cases <1 MiB single alloc); outcomes malformed 106,652 / oversized 19,806 / io 17,767 / eof 15,852. |
| Cancel races + drop under load (110 s) | 398 iterations vs 250 ms-delay mock (127 ok / 56 cancelled / 215 dropped): 0 timeouts, 0 issue errors, 0 thread panics, queue+live drained to 0, final completion Ok. Drop-under-load: shutdown frame queued behind 10x250 ms completions timed out (800 ms) -> kill path; no orphan mock process found after. |
| Debounce/flush ordering (70 s) | Deterministic probes 2/2 reproduced (F1); threaded (writer + 2 flushers, 0-2 ms apply->commit delay modelling serialization): **281/281 episodes diverged**, 0 range-fails. |
| Targeted probes | double_start spawns=2 (F3); gap1/gap2 didOpen missing (F4); shutdown_restart didOpen stays 1 (F5); didopen_loss 864 queue-full errs, first doc2 frame didChange (F6); execute_binary rename-overwrite + create-delete (F2); garbage_client diag=valid-only, hover range dropped, formatting drops OOB edit, definition Err(Permission) (F8); dup_plan 2/2 (F9). |

## Benches (Divan, median; run 2 — run 1 under parallel-agent load avg 5.15 gave position 34.3 us / overhead 1.44 us, not reproduced)
| Bench | Mine | W8 after | Budget/verdict |
|---|---|---|---|
| client_overhead_encode_decode_mock_reply | 866 ns | 882 ns | fixture <=5 ms PASS (excludes tasks/pipe) |
| diagnostics_batch_5k | 3.29 ms | 2.94 ms (+12%) | <=20 ms PASS (fixture ranges on 1-byte lines now all drop per M1 — parse dominates) |
| diagnostics_typed_route_5k / value_route_5k | 3.30 ms / 30.2 ms | 3.08 / 32.39 ms | typed opt #1 holds (~9x) |
| diagnostics_snapshot_deep_clone_5k / shared | 221.8 us / 74.5 ns | 215.6 us / 68.6 ns | opt #4 holds |
| position_batch_5k | 19.0 us | 19.9 us | <=1 ms PASS |
| rust-analyzer first diagnostics (ignored test) | 1.507 s, RSS delta 588,412 KB (RA itself) | 0.81 s (W8); RSS 593,212 KB (W7) | <=3 s PASS; completion=Ok(0 items) printed |


## Ranked remaining optimizations (estimates labelled)
| # | Opt | Evidence / proving bench |
|---|---|---|
| 1 | Use `snapshot_shared` in `code_action_pending` diagnostics set (`client.rs:1474` deep-clones today) | Measured here: deep 221.8 us vs shared 74.5 ns @5k store. |
| 2 | F1 fix by draining instead of cloning peeked changes + indexing commit by uri (today `sync.rs:429` scans all docs per change; peek clones every `Box<str>`, then client copies again into `serde_json::Value`) | Est. unverified; bench flush with 200-change batch x 100 docs. |
| 3 | DocCoords rebuild outside the docs lock in `did_change` (W8-deferred opt #3) | W7 measured ~0.65 ms @210 KB (est. ~3 ms/MB there, not re-measured here); bench did_change on 1-10 MB text. |
| 4 | Replace `windows(...).any` diag scan (`server.rs:1194`, O(n x 31) on up to 64 MiB frames) with first-bytes method gate / single-pass needle search | Est. unverified; bench 64 MiB publishDiagnostics frame dispatch. |
| 5 | Deadline-aware debounce timer sleep (`client.rs:711` fixed-interval sleep-then-check: worst flush latency ~150 ms vs 75 ms target, est.) | Probe flush-latency distribution under continuous typing. |

## Owner notes
- ADR-0004 amendment text is ready in `research/notes/W8-fix-lsp.md` owner #1 but still not in the ADR (`lib.rs` points to the W8 note); amend 060 s3 (async tasks vs blocking threads) and s10 (exact allowlist vs minus-secrets). `LspSync.tla` is still version-only — the Rust oracle covers text until amended. The W8 workspace blocker (scode-bench `lsp_diagnostics_5k`) is FIXED at this HEAD: workspace = 440 passed, 0 failed.
- Inspection-only (unprobed): `responded_at` is captured after `send_request` (`client.rs:968`) — an edit between position conversion and capture defeats the stale guard in a narrow window; capture rev before building params. The flush timer holds `ClientInner` up to its 30 s deadline after Client drop (no spawns post-drain). `Client::execute_plan` rejects open-doc writes by design (`client.rs:1770`) — rename plans for open docs must be applied editor-side, not via FileOps.