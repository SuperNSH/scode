# W30 fix — scode-lsp (W29 measured rows)

| | |
|---|---|
| Status | complete (all rows shipped, none reverted) |
| Owner | w30-fix-lsp agent for orchestrator (t5g) |
| Last updated | 2026-12-15 |
| Depends on | research/notes/w29-perf-lsp.md, research/briefs/W30-fix-lsp.md |
| Branch | opt/w30-fix-lsp (worktree scode-wt-w30-fix-lsp) |

Method: every row red-first in crates/scode-lsp/tests/w30_regressions.rs (counting global allocator + serial lock; existing public APIs only, so all 10 tests compiled and failed pre-fix). Numbers are --release; loads are 1-min at run start. Probe = W29 probe copied to $HOME/cache/w30-fix-lsp-probe repointed at this worktree.

## Findings

| row | fix (file:line) | test (file:line) | red assertion quoted (pre-fix) | before -> after | guards run |
|---|---|---|---|---|---|
| O1 | server.rs:1148 park on Notify (enable-then-recheck incl. Degraded/stop); notify_waiters at :1118 shutdown, :1463 malformed-stop | w30_regressions.rs:459 | `idle voluntary switches 104 over 2s (bound 20, pre-fix ~106)` | probe idle real client 523/10s -> 3/10s (load 18.8 -> 5.2); test 104/2s -> 1/2s | m4 watchdog test, integration restart/notify suites (33 tests) |
| O2 | sync.rs:374 clone coords rope + apply_edits_to_rope + DocCoords::from_rope (gated :310); DocState String mirror removed, materialized only on reopen/full-send/save/snapshot (sync.rs:155) | w30_regressions.rs:179 | `did_change on 1MB doc allocated 1109 times (bound 20, pre-fix ~1103)` | allocs 1109 -> 11; probe didchange 1MB p50 922.8 -> 238.9 us, min 657.9 -> 230.2 us (load 18.8 -> 5.2) | c1 text-oracle proptest both encodings, fuzz below |
| O3 | transport.rs:486 parse_response_fast + ReqQueue carries frame Vec<u8> (transport.rs:566); router.rs:440 Pending bytes; client.rs:824 decode_response typed envelopes; features.rs:197 owned convert_completion | w30_regressions.rs:395 (+mock big_completion) | `completion reply of 1000 items allocated 23095 times (bound 6000, pre-fix ~21010)` | allocs 23095 -> 4087 per 1000-item reply | mock feature tests all kinds, --ignored real rust-analyzer test pass |
| O4 | client.rs:623 serialize lsp_types::DidChangeTextDocumentParams via transport.rs:538 encode_notification_typed + server.rs:721 | w30_regressions.rs:422; wire guard transport.rs:733 | `200-change didChange flush allocated 8058 times (bound 400, pre-fix ~5217)` | allocs 8058 -> 223; probe typed-encode replica 5217 allocs/378.7us -> 205/36.5us | parsed-Value equality ranged/full/multi (transport.rs:733); mock record didChange version=201 changes=200 |
| O5 | sync.rs:115 ContentChangeOut.text Box<str> -> Arc<str> (edit text Arc::clone, zero-copy) | w30_regressions.rs:201 | `second peek reallocated change text (peek must clone refcounts, not bytes)` | peek allocs 200 -> 3 (200x4KB); probe flush 100doc x200 allocs 20201 -> 201, p50 1638.2 -> 186.3us | F1 late-commit tests, fuzz |
| O6 | positions.rs:154 utf16_offset_to_lsp_fast (bounds proven by utf16 conversion); sync.rs:362-363 call sites; public line_col_to_lsp M1 check retained | w30_regressions.rs:237; positions.rs:300 equivalence/OOB | `unicode utf16 range conversion best 901ns/pair (bound 900ns, pre-fix ~1.6us)` (marginal at load 13) | best 901ns -> 429ns/pair release; probe proposed-chain row 0.8us p50 | positions tests incl. unicode proptests |
| O7+O8+O9 | transport.rs:323 take+read_to_end into spare capacity (no resize zeroing), :56 memchr newline, :227 borrowed &str header parse; memchr already-pinned workspace dep added to crate (+1 Cargo.lock edge) | w30_regressions.rs:320 (O7), :287 (O9) | O9 `200 frame headers allocated 401 times (bound 20)`; O7 `650KB frame read best 27.221us (bound 24us)` | headers 401 -> 1 alloc/200; frame best 27.2 -> 17.5us; probe next_frame_diag5k min 30.9 -> 19.5us, p50 32.2 -> 23.5us | transport roundtrip, frame_caps (3), integration |
| O11 | server.rs:230 nested borrowed-key DiagnosticsStore (generation :421 zero-alloc get, snapshot no key clones); server.rs:429 change_waiter Notify; client.rs:1272 diagnostics_debounced parks on waiter until 150ms expiry/deadline | w30_regressions.rs:371,:479 | gen `allocated 2 times (bound 0)`; debounced `switches 259 while awaiting (bound 60)` | gen allocs 2 -> 0; probe snapshot_shared@501 1.0 -> 0.2us, uri_generation 0.8 -> 0.1us; debounced switches 259 -> 36-40 (shipped window) | diagstore W14/L2 tests, diagnostics integration tests |

## Harness before/after (2 runs each, --release -p scode-bench)

| scenario | before (load 19.6/13.7) | after (load 5.3/6.3) | reading |
|---|---|---|---|
| lsp_client_overhead overhead_ms | p50 0.0005/0.0006, allocs/op 12 | p50 0.0008/0.0008, allocs/op 12 | scenario decodes a Value replica in bench code (unchanged path); ns-scale move not attributed, allocs identical |
| lsp_diagnostics_5k diagnostics_ms | p50 7.30/7.51, allocs/op 20004 | p50 5.96/4.92, allocs/op 20004 | scenario bypasses framing (direct parse+convert); delta is load variance, no gain claimed |

No harness scenario covers O1/O2/O4/O5/O11-notify; those are measured by probe + regression tests above.

## Fuzz + verify

- W10-style fuzz (scratch $HOME/cache/w30-fuzz, not committed): 70.0s total. Sequential oracle 23s: 276,304 episodes / 2,901,674 deltas, 0 divergences (both encodings). Concurrent writer + 2 flushers 47s: 182,202 writer deltas, 0 range-fails, final server == truth. First fuzz run caught a harness bug (writer drained its own truth without a delta), fixed in harness only, reran clean.
- Crate: cargo test -p scode-lsp --all-targets = 62 unit + 3 frame_caps + 33 integration + 11 w30 passed, 1 ignored; --ignored real rust-analyzer passed (3.92s).
- Workspace: cargo clippy --workspace --all-targets -- -D warnings clean; cargo fmt --all -- --check clean; cargo test --workspace --no-fail-fast = 674 passed / 0 failed / 5 ignored (660 baseline + 14 new: 11 in w30_regressions.rs incl. mock entry, 2 transport, 1 positions).
- Scope: crates/scode-lsp/** only, plus Cargo.lock memchr edge and this note. No unsafe in src; no new root pins.

## For the owner

1. docs/prd/060-lsp.md section 9, add: "Idle wake-ups <= 1/s per Ready server (voluntary+nonvoluntary ctxt switches summed over runtime threads, 10 s, mock Ready)" — measured post-fix 3/10s.
2. docs/prd/060-lsp.md section 9, add: "didChange mirror update <= 250 us p50 on 1 MB doc, single-char insert (probe method)" — measured 238.9us p50 / 230.2us min at load 5.2.
3. docs/prd/060-lsp.md section 9, add allocation budgets: "completion reply of 1000 items <= 6000 allocs (counting allocator, mock script)" (measured 4087); "200-change didChange flush <= 400 allocs" (measured 223); "didChange on 1 MB doc <= 20 allocs" (measured 11).
4. ADR-0004 follow-up text: "ReqQueue carries raw frame bytes; features decode typed response envelopes with from_slice; didChange serializes DidChangeTextDocumentParams. Wire JSON unchanged (parsed-Value equality test)." No ADR text change needed beyond this note if owner prefers.
5. API note: ContentChangeOut.text changed Box<str> -> Arc<str> (pub type, no downstream crate used it; verified by grep). Replay/didChange semantics unchanged.

## Disagreements, with evidence

- O6 red was marginal (901ns vs 900ns bound at load 13); post-fix best 429ns. Shipped timing tests scale bounds under cfg!(debug_assertions) (O6 18us, O7 1ms) because cargo test --workspace runs debug; release numbers above are the measured claims.
- O11 debounced shipped test was restructured after the red run (generation-synced start, 600ms of 100ms publishers) with bound unchanged at 60; red quote is from the original version. Brief's <=20 wakeups/10s for debounced is not the shipped window; whole-client idle is separately 3/10s by probe.
- Diagnostics notifications still fall back to the generic Value route on typed-fast-path miss (pre-existing opt#1 gate compression (server.rs handle_diagnostics): unchanged by design; O3 scope was feature replies.
- Initialize still decodes its result once as Value (cold path, capabilities parsing unchanged).
- O12/O13/O14 untouched per brief (measured no-gain / harness-record dependency).
