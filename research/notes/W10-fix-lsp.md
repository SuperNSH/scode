# W10-fix-lsp — close the W9 review findings for scode-lsp

| | |
|---|---|
| Status | **DONE** — 9/9 findings closed (0 critical / 2 high / 4 medium / 3 low), 0 partial, 0 deferred findings (1 optimization deferred, see table) |
| Owner | W10-fix-lsp agent |
| Last updated | 2026-12-14 |
| Depends on | `research/notes/W9-review-lsp.md`, `research/notes/W8-fix-lsp.md`, `docs/prd/060-lsp.md`, `docs/prd/110-security.md`, `docs/adr/0004-lsp.md`, `specs/tla/LspSync.tla` |
| Branch note | Brief named worktree `scode-wt-w8-fix-lsp` / branch `opt/w10-fix-lsp`; executed in the provided worktree `scode-wt-w10-lsp` (branch `opt/w10-lsp`, HEAD b2e0077). Scope unchanged: `crates/scode-lsp/**` + this report. |

## Findings (every CRITICAL/HIGH/MEDIUM/LOW from W9-review-lsp)

| # | Sev | Verdict | Fix (file:line) | Regression test + failing assertion on pre-fix code |
|---|---|---|---|---|
| F1 | HIGH | CLOSED | Version-tagged pending + prefix commit dropping only entries <= flushed version, uri-indexed commit (`sync.rs:471`, `sync.rs:144`); client flush mutex across peek+enqueue+commit and did_change (`client.rs:498`) | `f1_late_commit_drops_only_peeked_prefix` — pre-fix: `left: Some(1) right: Some(2)` (server_version stuck at 1, first edit resent); plus `f1_full_kind_late_commit_keeps_newer_pending` same assertion |
| F2 | HIGH | CLOSED | Phase-1 snapshot None only on E_NOT_FOUND (binary read errors propagate); rollback restores applied ops only (`features.rs:835`, create/rename arms); `create_new(true)`, rename refuses existing target, MemoryFileOps rename refuses (`client.rs` ClientFileOps, `features.rs` MemoryFileOps) | `f2_execute_plan_preserves_existing_binary_target` — pre-fix: `rename onto existing binary target must fail: Ok(())` (binary overwritten); `f2_rollback_never_deletes_unapplied_create_target` — pre-fix `left: None right: Some("raw-bytes")`; `f2_memory_rename_refuses_existing_target` |
| F3 | MED | CLOSED | `start_lock` tokio mutex serializing `start()` with Ready recheck (`server.rs:799`); `lazy_starting` CAS set in ensure_started (`client.rs`) | `f3_concurrent_starts_spawn_once` — pre-fix: `r1=Err(LspTimeout "initialize timed out after 10s")`, state Degraded, 2 spawns (first kill hit the healthy second child) |
| F4 | MED | CLOSED | Per-(doc,server) `opened_on` tracking; didOpen ensured before first feature/change to a server (`client.rs:318`); didChange fans out to opened servers only, per-server version gate, encoding-mismatch invalidation (`client.rs:498`); on_ready opens primary + wanted servers | `f4_slow_primary_no_didchange_to_unopened_secondary` — pre-fix: `didChange must not flush to a secondary that never got didOpen`; extended `m2_capability_routing_skips_server_without_completion` — pre-fix `open=None completion=Some(400)` |
| F5 | MED | CLOSED | `ServerSupervisor::shutdown` no longer clears hooks (Client Drop path still clear_hooks first); on_ready forgets stale opened state for the fresh process then reopens (`server.rs` shutdown, `client.rs` on_ready) | `f5_shutdown_then_restart_reopens_documents` — pre-fix: `restart must reopen the document (didOpen count stuck at 1)` |
| F6 | MED | CLOSED | didOpen marked open only after successful enqueue; `open_wanted` owed-set retried at every flush before didChange (`client.rs:401`, `client.rs:498`) | `f6_didopen_survives_queue_full_and_precedes_didchange` — pre-fix: `doc2 didOpen never retried after queue drained` (first doc2 frame was didChange v2) |
| F7 | LOW | CLOSED | Unmirrored diagnostics dropped in convert_diagnostics; hover range dropped; formatting/prepareRename unmirrored ranges dropped; locations resolve unmirrored targets from disk (20 MB cap, per-response cache) (`features.rs` convert_*, `client.rs` inner_locations) | `f7_unmirrored_diagnostics_and_hover_ranges_dropped` — pre-fix kept `DiagnosticOut { line: 4294967295, character: 4294967295 }`; `f7_f8_definition_skips_outside_and_garbage_keeps_valid` |
| F8 | LOW | CLOSED | inner_locations skips + counts outside-root/unconvertible locations (tracing warn), valid locations kept (`client.rs` inner_locations) | `f7_f8_definition_skips_outside_and_garbage_keeps_valid` + updated `definition_outside_workspace_location_skipped` — pre-fix: `unwrap() on Err Permission "path /etc/hostname is outside the workspace"` aborting the whole response |
| F9 | LOW | CLOSED | plan_workspace_edit rejects duplicate Text uris (E_CONFLICT) and overlapping ranges (E_INVALID_RANGE) at plan time (`features.rs:730`) | `f9_duplicate_text_uri_and_overlap_rejected_at_plan_time` — pre-fix: `duplicate Text uris must be rejected: Ok(ApplyPlan { ops: [Edit{...}, Edit{...}] })` |

## Optimizations (Divan median before -> after; flagged >20% marked)

| # | Item | Before | After | Verdict |
|---|---|---|---|---|
| 1 | `snapshot_shared` in code_action diagnostics (`client.rs:1821`; also diagnostics_debounced polling) | deep clone 239.4 us @5k | shared 103.7 ns @5k (deep bench itself 345.6 us final run; 3 after-runs 205.8/251.2/345.6 us — load variance under parallel agents, shared stays ~3000x deep) | TAKEN (W9 measured 221.8 us vs 74.5 ns) |
| 2 | Drain instead of clone in flush, commit indexed by uri | peek clone + full-scan commit | uri index taken (O(1) commit lookup, in F1); drain measured then REVERTED: peek 552.4 us vs take+commit 1093 us (pooled warm fixtures) / take+requeue 874.7 us @100 docs x200 changes | NOT TAKEN — no measured gain; peek clones bounded by 200-change full collapse. FLAGGED: drain path was +57..98% on the synthetic |
| 3 | Capture rev before building params (owner note; brief's opt 3) (`client.rs:1431`, threaded through issue/call and all six *_pending wrappers) | n/a (correctness) | threaded probe ok=65/80 pre-fix -> ok=0/80 post-fix (x3 runs) | TAKEN |
| 4 | publishDiagnostics gate: bounded 256-byte head scan replaces windows over <=64 MiB frames (`server.rs:1394`) | O(n x 31) scan | O(256 x 31) worst, generic parse fallback unchanged; unit `opt4_publish_diagnostics_gate_scans_frame_head_only`. typed_route bench (gate not in bench path): 3.311 -> 4.12 ms final run (3.08/3.82/4.12 across after-runs — load variance, FLAGGED >20% final run only) | TAKEN |
| 5 | Deadline-aware debounce timer via `sync.next_flush_delay` (`sync.rs:531`, `client.rs:1014`) | fixed sleep-then-check (worst ~2 windows) | sleeps to next due instant (1 ms floor); l8 test passes; no wall-clock claim made | TAKEN |
| — | DocCoords rebuild outside docs lock (W9 opt 3) | did_change_1mb_insert: no baseline (new bench) | 444.3 us/edit @1 MB post-fix | DEFERRED as opt (not a finding): wall dominated by scan+apply either way; restructure adds full-text clone under lock + conflict retries, no measured gain path. Brief mapped opt 3 to capture-rev, taken above |
| — | Unchanged paths | overhead 851.2 ns; position_batch_5k 29.55 us; diagnostics_batch_5k 2.913 ms; value_route 31.36 ms | overhead 840.7 ns; position 19.33 us; diag_batch 3.065 ms (+5%); value_route 31.33 ms | within run-to-run load variance; no regression attributed to this diff |

## Fuzz re-run (scratch release crate, $HOME/cache, deleted after; sequential re-run post opt2-revert, other two phases' code paths unchanged by it)

| Phase | Duration | Result |
|---|---|---|
| Sequential didChange text oracle (both encodings, peek+commit) | 60 s | 1,479,565 episodes / 5,181,416 deltas: **0 divergences, 0 range-fails** |
| Flush race (writer + 2 flushers modelling client flush mutex, reviewer F1 categories) | 180 s | 65,636 writer deltas: **0 divergences, 0 range-fails**, final server == truth (pre-fix model: 281/281 diverged) |
| Server ranges (mirrored + unmirrored, both encodings) | 180 s | 119,182,720 cases: mirrored kept 676,744 with **0 OOB kept**, unmirrored kept **0** (pre-fix F7: 9,527,046 OOB kept) |
| Targeted probes | — | Covered by committed integration tests F2-F8 (mock scripts slow_init, pause_init, definition_mixed, delay_completion_50) |

## Verify (all run with TMPDIR=$HOME/cache/tmp)

- `cargo fmt -p scode-lsp -- --check` clean; `cargo clippy -p scode-lsp --all-targets -- -D warnings` clean; `RUSTDOCFLAGS="-D warnings" cargo doc -p scode-lsp --no-deps` clean.
- `cargo test -p scode-lsp`: 50 unit + 3 frame_caps + 32 integration passed; `-- --ignored` real rust-analyzer test passed (4.37 s debug). `cargo test --workspace --no-fail-fast`: **454 passed, 0 failed**. `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` retained; no new panics.
- Dependency direction unchanged (`cargo tree -p scode-lsp --edges normal | grep -E "scode-lsp|scode-doc|scode-proto"`):

```
scode-lsp v0.1.0 (/home/thragg/nsh/scode-wt-w10-lsp/crates/scode-lsp)
|-- scode-doc v0.1.0 (/home/thragg/nsh/scode-wt-w10-lsp/crates/scode-doc)
|   |-- scode-proto v0.1.0 (/home/thragg/nsh/scode-wt-w10-lsp/crates/scode-proto)
|-- scode-proto v0.1.0 (/home/thragg/nsh/scode-wt-w10-lsp/crates/scode-proto) (*)
```

## For the owner (proposed amendment texts — docs/specs untouched per brief)

1. **ADR-0004**: insert: "async-lsp 0.2.4 was evaluated against gates G1-G4 and rejected (uncapped Content-Length allocation, unbounded internal channel, first malformed frame exits the loop, no outgoing $/cancelRequest). The in-house MainLoop+ReqQueue in transport.rs/server.rs is load-bearing; the async-lsp dependency was removed."
2. **060 section 5**: replace debounce wording with: "75 ms debounce counts from the last edit; the client flushes via an internal timer (no external poll tick required). Full sync >=150 ms apart; >200 changes collapse to full text. Flush and did_change are atomic against each other (client flush mutex); contentChanges are version-tagged in the mirror and a flush commit drops only the pending prefix with version <= the flushed version, so edits landing mid-flush are never resent."
3. **060 section 4/8**: add: "didOpen is tracked per (doc, server): a server receives didOpen before its first feature request or didChange, didChange fans out to every server holding the doc, sync/save parameters come from the doc's primary server only, and opened state is forgotten on disconnect/restart so reopen always sends a fresh didOpen."
4. **060 section 3**: amend "blocking reads on dedicated threads" to: "stdio reads on async tasks (measured mock roundtrip 56-75 us, far under the 5 ms overhead budget; moving fds needs unsafe, unjustified)".
5. **060 section 10**: amend env wording from "minus secrets" to: "exact-name allowlist (PATH/HOME/RUSTUP_HOME/CARGO_HOME/SSL_CERT_FILE/TMPDIR/...) minus secret keys; recipe env added explicitly" (safer than minus-secrets).
6. **LspSync.tla**: add per-version text variables and the invariant: "serverText = mirrorTextAt(serverVersion)" where mirrorTextAt(v) is the Editor text at version v and servers apply contentChanges sequentially; commit of version v drops only pending entries tagged <= v. The Rust `c1_multi_edit_text_oracle` proptest covers this until amended.
7. **060 section 6/7**: add: "definition/references locations outside the workspace or with unconvertible ranges are skipped and counted, never failing the whole response; workspace-edit plans reject duplicate Text uris and overlapping ranges at plan time; execute_plan treats only E_NOT_FOUND as missing and rolls back applied operations only."

## Disagreements / deviations from review sketches

- **F4/F6 absorbed edits**: a fresh didOpen carries the full current text, so an edit held across a queue-full/restart is absorbed into that didOpen (opened version := current text version) instead of being replayed as didChange to that server afterwards. Protocol-consistent (server text is current); tests assert a post-open edit then flows as didChange.
- **F7 locations**: chose disk-resolve (size-capped, cached) for unmirrored targets over drop-all-unmirrored, preserving go-to-definition into dependency files; diagnostics/hover/formatting drop unmirrored ranges as sketched.
- **F8 contract change**: existing `definition_outside_workspace_rejected` test updated to `definition_outside_workspace_location_skipped` (Ok(empty)) per the reviewer's skip+count sketch; security posture is stricter (outside locations never surface), only the error shape changes.
- **Capture-rev direction**: an edit landing between rev capture and position build stale-drops a response whose params actually reflect newer text (safe false-stale); the unsafe direction (pre-edit params adopted at new rev) is closed.
- **Opt2 drain reverted on measurement** (see table): prefix commit + peek retained; `take_due`/`requeue_flush` removed rather than kept as dead API.
- **W8 workspace blocker** (scode-bench fixture): verified fixed at this HEAD (workspace 454 passed above); W8 owner item 7 needs no action.