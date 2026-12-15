# W34 fix — scode-lsp (W33 rows R1-R4)

| | |
|---|---|
| Status | complete (4/4 rows shipped, 0 reverted) |
| Owner | w34-fix-lsp agent for orchestrator (t5g) |
| Last updated | 2026-12-15 |
| Depends on | research/notes/w33-review-lsp-doc.md (+ probe), research/notes/w30-fix-lsp.md |
| Branch | opt/w34-fix-lsp (worktree scode-wt-w34-fix-lsp) |

Method: R1/R2 red-first on pre-fix HEAD (4c9fbb8 src) via new tests + reviewer probe; R3/R4 red on base d4cdccb (+HEAD mock fixture only) with the new test file. All numbers --release unless noted; loads 1-min 7.4-12.6 during runs.

## Findings

| row | fix (file:line) | test (file:line) | red assertion quoted (pre-fix) | before -> after (with load) | guards run |
|---|---|---|---|---|---|
| R1 | server.rs:880 set_state signals Degraded (:887 signal_disconnect) / notifies Failed (:888 notify_waiters); redundant signals removed (:1051 init-fail, :1511 disconnect, hooks first :1510); park loop :1154 rechecks after every wake (existing enable+recheck retained) | w30_regressions.rs:625 | HEAD: `W34 R1 regression: watchdog never reached Failed after spawn-failure Degraded: status=[ServerStatus { state: Degraded, detail: "spawn failed", failures: 0 }] after 10.009988978s` | probe HEAD: Degraded(0) at 3s and +2s after manual restart -> probe after: Degraded(3)->(4)->Failed(5) at 401ms, manual restart re-arms to Failed(5); test: Failed in 350ms | m4 watchdog unit test, integration restart suites (33), probe watchdog after |
| R2 | sync.rs:241 did_open validates Url once, E_LSP + detail, no state inserted (:244); client.rs:595 flush parses same uri, typed path unchanged for valid uris, verbatim-uri generic fallback on parse error (unreachable via public open) so pending can never wedge | w30_regressions.rs:699, :729 | HEAD: `W34 R2 regression: open_document accepted an invalid document uri: DidOpenOut { uri: "not a uri", ... }`; probe HEAD: `flush1=Err(E_LSP "invalid document uri not a uri") flush2=Err(...)`, didOpen verbatim, no didChange | after: open fails `E_LSP invalid document uri not a uri: relative URL without a base` (detail = parse error), did_change/flush leave nothing; untitled control: flush Ok(1)/Ok(0), record `didChange version=2 changes=1 full=0 range=1 uri=untitled:Untitled-1` | transport typed-encode equality unit test, mock integration didChange suites, probe uri after (panics on probe unwrap at open = fail-at-open) |
| R3 (o6) | tests only: w30_regressions.rs:272 fast vs checked chain (utf16_to_line_col + line_col_to_lsp) interleaved best-of, ratio >=1.5 + 3us ceiling (release) / 18us (debug) | w30_regressions.rs:272 | base d4cdccb: `O6 regression: fast/checked ratio 1.02 (fast 755ns/pair, checked 772ns/pair, bound >= 1.5 in-process; pre-fix fast was the checked chain)` (old absolute 900ns bound passed base at 853ns per W33) | base ratio 1.02 -> HEAD 1.69-1.79 over 5 runs (fast 413-529ns/pair, checked 728-896ns), load 8.9 | positions equivalence/OOB unit tests (incl. fast==checked all offsets/encodings) |
| R3 (o7) | tests only: w30_regressions.rs:373 reused-stream alternating fast vs manual checked (header + resize-zero + read_exact), release ratio >=1.05 + 250us avg ceiling, debug ceiling 10ms | w30_regressions.rs:373 | base: `O7 regression: fast/checked ratio 0.99 (fast 81.005us, checked 79.922us, bound >= 1.05 in-process; ...)`; original HEAD test today (pre-change): `o7 frame650k best=434.648us bound=24us` FAILED release at load 11 | base 0.99 -> HEAD ratio 1.06-1.20 over 10 release runs (best-round avg fast 66-82us, checked 73-98us) | frame_caps (3), transport roundtrip units |
| R4 | tests only: w30_regressions.rs:19 why-comment corrected (worker-thread allocs excluded by design); :507 o3 bound 6000 -> 5000 thread-local | w30_regressions.rs:487 | base: `O3 regression: completion reply of 1000 items allocated 7086 times on the calling thread (bound 5000 thread-local, pre-fix 7086 thread-local / ~21010 global-era)` | base 7086 > 5000 red -> HEAD 4085, identical on 5/5 release runs (bound margin 1.22x HEAD, 1.42x base) | mock big_completion warm assert (1000 items, first label) |

## Harness before/after (2 runs each, --release -p scode-bench, after load 7.9-8.6)

No scenario covers R1/R2/R3/R4 paths (W30 measured the same); included as no-regression guards. lsp_client_overhead p50 0.0006/0.0005ms allocs/op 12 (W30 before 0.0005/0.0006/12, after 0.0008/0.0008/12). lsp_diagnostics_5k p50 3.96/3.57ms allocs/op 20004 (W30 before 7.30/7.51, after 5.96/4.92, loads 19.6/13.7 vs 5.3/6.3 then, 7.9-8.6 now). Alloc counts identical; no gain claimed for W34 rows from harness.

## Fuzz + verify

- Text-oracle fuzz: `c1_multi_edit_text_oracle` PROPTEST_CASES=6000000 --release: 98.40s, 0 failures (load 11-12 at start).
- W10 concurrent fuzz (scratch $HOME/cache/w34-fuzz = w30-fuzz repointed, 70s): sequential 23s 211,759 episodes / 2,223,751 deltas 0 divergences; concurrent writer+2 flushers 47s 205,569 writer deltas, 0 range-fails, final server == truth.
- Crate debug: `cargo test -p scode-lsp --all-targets` = 62 unit + 3 frame_caps + 33 integration (mock-server suites) + 14 w30_regressions passed, 1 ignored. Release w30_regressions: 14/14.
- Ignored real-server (--release --ignored): 1st attempt FAILED `rust-analyzer to first diagnostics 4.072149193s exceeds 3s budget` at load 12.55; rerun passed at 1.91s. Recorded as load flake, not hidden.
- Clippy `cargo clippy --workspace --all-targets -- -D warnings` exit 0; `cargo fmt --all -- --check` clean.
- Workspace debug `cargo test --workspace --no-fail-fast`: 704 passed / 0 failed / 5 ignored = HEAD total 701 (41fc800 per W33 workspace-test.txt; 4c9fbb8 is docs-only) + 3 new w34 tests.

## For the owner

1. docs/prd/060-lsp.md section 9, add: "A spawn/pipe/initialize failure Degraded episode reaches watchdog give-up without manual intervention (Failed after 5 consecutive failures; 20ms backoff-base probe: Failed(5) at ~0.35-0.40s); manual restart_server re-arms the watchdog (Degraded -> Failed again)."
2. docs/prd/060-lsp.md section 9, add: "Document URIs are validated once at open (Url::parse): an invalid URI fails did_open/open_document with E_LSP (invalid document uri <uri>: <parse error>, detail = parse error) and leaves no sync state; didChange sends the same URI string didOpen sent."
3. docs/prd/060-lsp.md section 9, replace the o6 absolute budget with: "utf16_offset_to_lsp fast chain >= 1.5x the checked chain measured in-process on the unicode fixture (HEAD 1.69-1.79x release), fast <= 3us/pair ceiling."
4. docs/prd/060-lsp.md section 9, amend the completion allocation budget to: "completion reply of 1000 items <= 5000 allocations on the calling thread (thread-local counting allocator; HEAD 4085; worker-thread allocations excluded by design)."

## Disagreements, with evidence

- R3/o7 bound is >=1.05x release-only, not >=1.5x: the reproduced hot-buffer gain is ~1.1x. Alternating reused-stream runs: HEAD ratio 1.06-1.20 (10 runs), base 0.99. Sequential-pass measurement gave 1.06-2.82 and sum-of-all-pairs gave 0.86-2.01 (load/cache artifacts in both directions). A >=1.5x o7 assertion would be false/flaky against the reproduced 1.1x gain, so o7 ships ratio-form at the calibrated bound plus the 250us ceiling; o6 ships >=1.5x as briefed. The o7 measurement also changed from fresh-clone-per-iteration (fails HEAD release today: 435-478us vs the old 24us bound, dominated by fresh 792KB allocation/page-fault churn, pre-existing on HEAD) to reused reader/body streams, matching the production reader_loop reuse.
- R1 Failed transitions use notify_waiters only (no pending flag): a pending signal on terminal Failed would make wait_for_disconnect spuriously re-enter the restart loop after give-up (traced cycle; probe confirms stable Failed(5), failures frozen at +2s). Binary-not-installed Failed therefore does not trigger watchdog retries, matching base polling semantics (only Degraded counted as a disconnect).
- R2 chose the brief's fail-at-open primary (over base-parity verbatim send); the verbatim flush fallback is defense-in-depth for state that bypasses did_open. The reviewer probe's uri scenario assumes base acceptance (`.unwrap()` on open) so after-fix it panics at open with the E_LSP above; the shipped regression tests encode the new contract directly.
- Real-server ignored test flaked once on timing (4.07s at load 12.55, rerun 1.91s); no code path in R1/R2 touches rust-analyzer startup latency measurably (one Url parse per open, notify on state change).
