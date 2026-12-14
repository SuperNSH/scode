# W12-fix-lsp — close W11 review findings for scode-lsp

| | |
|---|---|
| Status | **4 CLOSED / 0 PARTIAL / 0 DEFERRED** numbered findings (0 critical / 0 high / 2 medium / 2 low in W11 review) |
| Owner | W12-fix-lsp agent |
| Last updated | 2026-12-14 |
| Depends on | research/notes/W11-review-lsp.md, research/notes/W10-fix-lsp.md, research/notes/W9-review-lsp.md, docs/prd/060-lsp.md, docs/adr/0004-lsp.md, specs/tla/LspSync.tla |
| Method | Regression tests added first and run on pre-fix code (failing assertions below), then fixes; Divan before/after in one session; scratch fuzz in release under $HOME/cache/w12-lsp (deleted after); every shell exported TMPDIR=$HOME/cache/tmp |

## Findings

| # | Severity | Verdict | Fix (file:line) | Regression test + pre-fix failing assertion |
|---|---|---|---|---|
| M1 | MEDIUM | CLOSED | crates/scode-lsp/src/sync.rs:544 any_pending now requires !pending.is_empty() (Full placeholders live in pending, so Full stays covered); flush timer can terminate | m1_any_pending_false_when_no_pending_changes (sync.rs:1221) — pre-fix FAIL: 'any_pending must be false with zero pending changes' |
| M2 | MEDIUM | CLOSED | crates/scode-lsp/src/sync.rs:335-373 did_change coalesces adjacent edits (proto coalesce_edits) before descending conversion, only when Incremental and an adjacent pair exists; disjoint edits keep the zero-copy slice; mirror and conversion use the same source_edits | m2_adjacent_edits_at_cr_boundary_match_sequential_server (sync.rs:1267), Z+é+CR+X with [1-3->Y],[3-3->newline+Q] in Utf8+Utf16 — pre-fix FAIL: left: "ZYQX" right: "ZY\nQX" |
| L1 | LOW | CLOSED | crates/scode-lsp/src/features.rs:708 claim_plan_uri, called for every op in plan_workspace_edit (rename claims both sides; self-rename rejected); second claim is E_CONFLICT at plan time | l1_cross_op_uri_reuse_rejected_at_plan_time (features.rs:1459), 5 cases incl Rename a->b+Edit a, Delete a+Edit a, rename-new+Create — pre-fix FAIL: 'cross-op uri reuse (rename old side + text) must be rejected at plan time: Ok(ApplyPlan { ops: [Rename ... Edit ...] })' |
| L2 | LOW | CLOSED | crates/scode-lsp/src/client.rs:1653,1706 definition/references closures capture the negotiated enc; client.rs:2008-2012 inner_locations takes enc and decodes locations with it (was hardcoded Utf16) | l2_definition_references_use_negotiated_utf8_encoding (tests/integration.rs:1269) + mock script definition_utf8 (tests/common/mod.rs:440,457) replying utf-8 bytes 4..5 for x in ééx — pre-fix FAIL: 'utf-8 location bytes 4..5 must convert, got []' left: 0 right: 1 |

## Optimizations (Divan median, before -> after; flagged >20% explained below)

| Bench | Before | After | Delta |
|---|---|---|---|
| client_overhead_encode_decode_mock_reply | 1.381 µs | 880.7 ns | -36.2% |
| diagnostics_batch_5k | 2.898 ms | 3.175 ms | +9.6% |
| diagnostics_snapshot_deep_clone_5k | 229.4 µs | 216.2 µs | -5.8% |
| diagnostics_snapshot_shared_5k | 76.06 ns | 73.91 ns | -2.8% |
| diagnostics_typed_route_5k | 3.21 ms | 3.269 ms | +1.8% |
| diagnostics_value_route_5k | 30.73 ms | 30.69 ms | -0.1% |
| did_change_1mb_insert | 480.4 µs | 460.6 µs | -4.1% |
| flush_peek_clone_100docs_x200 | 572 µs | 551.4 µs | -3.6% |
| position_batch_5k | 20.03 µs | 20.71 µs | +3.4% |

- Touched paths are perf-neutral as designed: did_change benches use single inserts (no adjacent clone+coalesce), flush peek is unchanged. A second after-run gave did_change 471.7 µs, flush 571.4 µs, client_overhead 1.386 µs (+0.4% vs before) — the run-1 client_overhead -36.2% (>20% flag) is load noise on an untouched encode/decode path, as are diagnostics_batch swings between runs; no touched path moved >20% in either run.
- The substantive optimizations are the fixes themselves: M2 coalescing removes the whole harsh-adjacent failure class (fuzz below), M1 ends perpetual ~debounce timer wakeups while any doc is open, L2 is a Copy enum thread-through, L1 is O(ops^2) on tiny plans (ops are server-supplied edit lists, typically 1-10).

## Fuzz re-run (scratch release crate depending on the fixed crate; categories that failed in W11)

| Phase | Result |
|---|---|
| Sequential didChange oracle, harsh-adjacent (180 s, seed 0xC0FFEE123456789, both encodings, CR/LF pieces, adjacent insert/replace pairs, flush every 1/2/3/5 deltas) | 7,096,640 episodes / 21,289,517 deltas / 63,869,777 changes: **0 failures** (W11 harsh mode: 181 failed episodes) |
| execute_plan random differential vs sequential model (180 s, 1-4 ops over 4 uris, Text/Create/Rename/Delete) | 7,381,815 trials: ok_both=904,759 plan_errs=4,182,607 conservative_reject_seq_ok=181,592 exec_errs=2,294,449 **silent=0 atomic_breaks=0** (W11: 7/600 silent) |

## Verify

- cargo fmt -p scode-lsp + --check: clean. cargo test -p scode-lsp: 53 unit + 3 frame_caps + 33 integration pass, 1 ignored; --ignored real rust-analyzer pass (4.51 s). cargo clippy -p scode-lsp --all-targets -- -D warnings: clean. RUSTDOCFLAGS=-D warnings cargo doc -p scode-lsp --no-deps: clean. cargo bench -p scode-lsp: table above. cargo test --workspace --no-fail-fast: **518 passed / 0 failed / 3 ignored** (was 514; +4 new tests).
- Dependency direction unchanged, no Cargo.toml change: 'cargo tree -p scode-lsp --edges normal | grep scode-' gives scode-lsp -> scode-doc -> scode-proto and scode-proto (*) only; #![forbid(unsafe_code)] + #![deny(missing_docs)] untouched (lib.rs unchanged); inner_locations is private, no public API change.

## For the owner (exact proposed amendment texts — docs/specs untouched per brief)

1. ADR-0004: insert: 'async-lsp 0.2.4 was evaluated against gates G1-G4 and rejected (uncapped Content-Length allocation, unbounded internal channel, first malformed frame exits the loop, no outgoing $/cancelRequest). The in-house MainLoop+ReqQueue in transport.rs/server.rs is load-bearing; the async-lsp dependency was removed.'
2. 060 section 5: replace debounce wording with: '75 ms debounce counts from the last edit; the client flushes via an internal timer that terminates when no changes are pending (no external poll tick required). Full sync >=150 ms apart; >200 changes collapse to full text. Flush and did_change are atomic against each other (client flush mutex); contentChanges are version-tagged in the mirror and a flush commit drops only the pending prefix with version <= the flushed version, so edits landing mid-flush are never resent. Adjacent edits in a delta are coalesced before conversion to ranged changes.'
3. 060 section 4/8: add: 'didOpen is tracked per (doc, server): a server receives didOpen before its first feature request or didChange, didChange fans out to every server holding the doc, sync/save parameters come from the primary server for the doc only, and opened state is forgotten on disconnect/restart so reopen always sends a fresh didOpen.'
4. 060 section 3: amend 'blocking reads on dedicated threads' to: 'stdio reads on async tasks (measured mock roundtrip 56-75 us, far under the 5 ms overhead budget; moving fds needs unsafe, unjustified)'.
5. 060 section 10: amend env wording from 'minus secrets' to: 'exact-name allowlist (PATH/HOME/RUSTUP_HOME/CARGO_HOME/SSL_CERT_FILE/TMPDIR/...) minus secret keys; recipe env added explicitly' (safer than minus-secrets).
6. LspSync.tla: add per-version text variables and the invariant: 'serverText = mirrorTextAt(serverVersion)' where mirrorTextAt(v) is the Editor text at version v, servers apply contentChanges sequentially, adjacent edits are coalesced before conversion (a CR/LF merge at their shared boundary must not change serverText), and commit of version v drops only pending entries tagged <= v. The Rust c1_multi_edit_text_oracle proptest and m2_adjacent_edits_at_cr_boundary_match_sequential_server cover this until amended.'
7. 060 section 6/7: add: 'definition/references locations are decoded in the answering server negotiated position encoding; locations outside the workspace or with unconvertible ranges are skipped and counted, never failing the whole response; workspace-edit plans reject any uri touched by more than one operation (rename counts both sides), duplicate Text uris and overlapping ranges at plan time; execute_plan treats only E_NOT_FOUND as missing and rolls back applied operations only.'

## Deferred (inspection-only W11 owner notes, no severity assigned — not counted above) and disagreements

- DEFERRED: uri_index insert/remove atomicity vs docs (client open/close are flush-lock serialized today; a deterministic race regression needs a hook the private sync lacks); ClientFileOps::rename_file check-then-rename TOCTOU (needs a no-replace rename syscall, platform work); mixed-encoding server pairs re-didOpen per flush/feature (needs per-server didChange encoding conversion); ranked opt 5 DocCoords rebuild outside the docs lock (W10-deferred, needs clone+retry design, did_change_1mb is dominated by scan+apply).
- Disagreements: none with the findings or fix sketches. Choices within sketch: M2 clones+coalesces only on the adjacent Incremental path (disjoint edits produce byte-identical changes to before, keeping the two good code paths identical-cost); L1 unifies the duplicate-Text message into the general multi-op message (same E_CONFLICT code); L2 regression is at the public integration boundary (mock utf-8 script) rather than calling the private fn, so it compiles and fails on pre-fix code.
