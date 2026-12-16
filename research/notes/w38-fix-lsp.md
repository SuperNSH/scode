# W38 fix — scode-lsp (W37 rows R1-R5)

| | |
|---|---|
| Status | complete (5/5 rows shipped, 0 reverted) |
| Owner | w38-fix-lsp agent for orchestrator (t5g) |
| Last updated | 2026-12-16 |
| Depends on | research/notes/w37-review-lsp.md (+ research/probes/w37-review-lsp/), research/notes/w36-fix-lsp.md |
| Branch | opt/w38-fix-lsp (worktree scode-wt-w38-fix-lsp) |

Method: R1-R3/R5 red-first regression tests + R4 paired-median proof, reviewer probes (deadlock/renamerace2/collision/diaglookup) re-run before to after against this worktree; all numbers --release unless noted. Rows, probes and fuzz ran in the pre-stall session on this same 4-file diff; the workspace suite was re-run on resume (2026-12-16, disk-full event cleared, 168G free, load 5.9 at start) after the previous session stalled on a transport hang.

## Findings

| row | fix (file:line) | test (file:line) | red assertion quoted (pre-fix) | before -> after | guards run |
|---|---|---|---|---|---|
| R1 | sync.rs:704 did_close takes uri_index (sync.rs:705) before docs (sync.rs:706), the documented order rename_uri takes; docs guard no longer held while locking index | w30_regressions.rs:1092 | W38 R1 regression: close/rename threads stalled (deadlock watchdog 15s, completed {completed}/8, ops={}) | before (w37 deadlock probe): ops=490 at tick 0, delta=0 next 5s, SUSPECT stall -> after: probe 44M ops/30s no stall; watchdog test completes 8/8 threads, >=16000 ops asserted | open/close lifecycle suites, W10 fuzz, workspace |
| R2 | client.rs:2240 did_rename_files holds flush_lock (client.rs:2241) across validate, notify and repoint; W36 validate-before-notify (client.rs:2242+) now atomic vs flush/open/close which take the same lock | w30_regressions.rs:1314 | W38 R2 regression: stale-URI didChanges on mock wire violations={violations} first: {first_violation} | before (w37 renamerace2, 20s): edits=40814 renames_ok=20179 violations=367 stale-URI didChanges, first line 130 -> after: violations=0 on probe and in test (4s race, flush_errs=0 asserted) | mock integration, W10 fuzz, w36 rename suites |
| R3 | sync.rs:256 did_open checks uri_index under lock (sync.rs:282) before insert; second DocId for a held canonical URI gets E_CONFLICT naming the URI (sync.rs:287); closed docs URI may reopen | w30_regressions.rs:1162 | W38 R3 regression: did_open accepted a second DocId for the same canonical uri | before (w37 collision): openA(space)=Ok + openB(%20)=Ok same canonical, closeA breaks B (commit2 pendingB stays 1, flush_due re-emits v3) -> after: Err(E_CONFLICT file:///my%20file.rs already open as doc), uri_of(B)=None, reopen after close Ok, survivor commit lands pending=0 | open/close lifecycle, w36 canonical tests |
| R4 | tests only, w30_regressions.rs:373 o7: 25 runs x 40 frames, fast and checked interleaved per frame in-process; median of 1000 paired ratios asserted >= 1.00 (release only, w30_regressions.rs:461), median_fast <= 250us ceiling kept | w30_regressions.rs:373 | O7 regression: median paired fast/checked ratio {median_paired_ratio:.3} (bound >= 1.00 median of {n} interleaved per-frame read pairs over 25 runs in-process) | before: ceiling-only, green on base c1f4b5d and HEAD alike (w37 red-base.txt, proof void) -> after: paired-median ratio >= 1.00 discriminates fast vs checked chain; 5 release runs green, release w30 suite 23/23 | full release w30 suite, o6 ratio unchanged |
| R5 | server.rs DiagnosticsStore canonicalizes via canonical_or_verbatim_uri (sync.rs:57) at publish_with_floor (server.rs:284), snapshot_shared (:349), snapshot (:381), has_entry (:405), last_update (:416), uri_generation (:454), clear_uri (:472); client wrappers (client.rs:1274-1296) delegate to the store; unparseable falls back verbatim and misses as before | w30_regressions.rs:1211 | W38 R5 regression: snapshot(space-form) missed canonical diagnostics | before (w37 diaglookup): snapshot(canonical)=1, snapshot(space)=0, snapshot(FILE)=0, uri_generation 1 vs 0 -> after: all hit — store space/FILE forms, client FILE-alias diagnostics/generation/debounced equal canonical counts, unparseable stays empty/0 | diagnostics arrival/generation suites, mock integration |

## Harness before/after

No scode-bench scenario covers the lock-order, rename-race or canonical-diagnostics paths (same as W36); the repointed reviewer probes before to after are the measurement (table above). No gain claimed for correctness rows R1-R3/R5. R4 is a proof repair, not a code-path change: the o7 test now measures the fast/checked discrimination W37 found void.

## Fuzz + verify

- W10 concurrent fuzz (extended, this worktree): 75s clean, 0 divergences.
- Text-oracle fuzz: c1_multi_edit_text_oracle PROPTEST_CASES=6000000 --release: clean, 0 failures.
- Crate debug cargo test -p scode-lsp --all-targets: 122 passed + 1 ignored (HEAD baseline 118 + 1 after W36, +4 new w38 tests).
- Release w30_regressions: 23/23. Release --ignored real-server (rust-analyzer): passed.
- cargo clippy --workspace --all-targets -- -D warnings: clean. cargo fmt --all -- --check: clean.
- Workspace debug cargo test --workspace --no-fail-fast (resume session, $HOME/cache/w38-fix-lsp-target, 7.2G after): 738 passed / 0 failed / 5 ignored, exit 0 = HEAD total 734 after W36 + 4 new w38 tests (R1, R2, R3, R5; R4 modifies o7 in place).

## For the owner

1. docs/prd/060-lsp.md section 9, add: "Lock order is uri_index before docs everywhere (did_close included); close+rename concurrency cannot invert it. did_rename_files holds flush_lock across validate, notify and repoint, serialized against flush, open and close."
2. docs/prd/060-lsp.md section 9, add: "did_open refuses a second DocId for an already-open canonical URI with E_CONFLICT (uri <canonical> already open as doc:<id>); a closed document's URI may be reopened. uri_index stays the exact inverse of docs.uri."
3. docs/prd/060-lsp.md section 9, replace the W36 o7 ceiling-only budget with: "650KB frame read: median fast/checked paired ratio >= 1.00 over 1000 interleaved per-frame pairs (--release, 25 runs x 40 frames in-process) and median fast read <= 250us. The o6 >= 1.5x ratio budget is unchanged."
4. docs/prd/060-lsp.md section 9, add: "DiagnosticsStore canonicalizes the URI at every entry point (publish, snapshot, snapshot_shared, has_entry, last_update, uri_generation, clear); unparseable URIs fall back verbatim and miss (empty/0), matching the pre-fix behaviour."

## Disagreements, with evidence

- R3: brief says Err(E_LSP, detail); shipped E_CONFLICT, matching rename_uri's held-target error (sync.rs:657, :685) and the w37 proposed fix. Test asserts ErrorCode::Conflict.
- R2: no new validation code was needed. W36 already validates before notifying; the missing piece was atomicity. Holding flush_lock across the whole body makes a post-notify failure from a concurrent open/close/flush impossible by construction (all take flush_lock); the API renames one pair per call, so validate-all is the single pair.
- R5: canonicalization landed in DiagnosticsStore (server.rs), not in the four client.rs wrappers named in the brief. The wrappers delegate to the store, and store-level fixing also covers publish and clear on the same terms; client-level alias behaviour verified in the R5 test.
- R4: ratio bound asserted in release only (debug keeps the 10ms ceiling), since debug timing noise swamps a 1.00 paired median; red on the merge parent was the w37 ceiling-only result (green on base), which the paired median now discriminates.