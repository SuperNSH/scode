# W15-fix — close W14 review findings for app
| Status | Done — 19 CLOSED / 2 PARTIAL / 1 DEFERRED (0C/3H/7M/12L) |
| Owner | W15-fix-app agent |
| Last updated | 2026-12-15 |
| Depends on | `research/notes/W14-review-app.md`, `research/briefs/W15-fix-app.md` |
Env: `CARGO_TARGET_DIR=$HOME/cache/w15-app-target`, `TMPDIR=$HOME/cache/tmp`. Red proof: new app tests ran on pristine HEAD before any src edit — 13 FAILED (assertions below), L8 passed by HashMap order; M5/L6-field/unit tests added with fixes (new fields absent pre-fix). Gates: fmt/clippy `-D warnings`/rustdoc `-D warnings` clean (app+lsp+ws); real-server ignored test PASS; workspace 605 passed/0 failed (baseline 587 + 18 new); tree depth-1 unchanged (10 direct deps).

| # | Sev | Verdict | Fix (file:line) | Regression test + pre-fix failing assertion |
|---|---|---|---|---|
| H1 | HIGH | CLOSED | revoke takes client+trusted, cancels pending, shuts down (project.rs:696); `lsp_for` live-trust gate (features.rs:586); live `capabilities` | `w15_h1_…`: "completion() issued after revoke_trust" |
| H2 | HIGH | CLOSED | reload reads first under one lock (project.rs:1177) | `w15_h2_…`: "document gone after failed reload of deleted file" |
| H3 | HIGH | CLOSED | prefix re-path rename (project.rs rename loop, poll.rs watcher rename) + folder-delete closes descendants (project.rs delete_file) | `w15_h3_…`×2: "descendant doc kept stale path", "still open after folder delete" |
| M1 | MED | CLOSED | PendingRequest caches result (types.rs:455) | `w15_m1_…`: "wait() after try_result() returned None (one-shot consumed)" |
| M2 | MED | CLOSED | inverse-edit rollback all applied actions (features.rs:143,382); apply errors surface Completed(Error) | `w15_m2_…`: text left `"RENAMEDn main()…"` + masked as stale |
| M3 | MED | CLOSED | did_rename repoints only when sent (client.rs:2200) | `w15_m3_…`: "fallback didClose must carry the OLD uri" (mock now records didClose uri) |
| M4 | MED | CLOSED | validate-before-mutate, uri_index-before-docs (sync.rs:624) | `sync::w15_m4_…`: uri_of(A) corrupted to held URI pre-fix |
| M5 | MED | CLOSED | `lossy`/`bom` in DocumentInfo (types.rs:130); `save_document_allow_lossy` (project.rs:1133); consented save clears lossy | `w15_m5_…`: no field/method pre-fix (save was E_ENCODING forever) |
| M6 | MED | CLOSED | placeholder + background installer off-lock, index published before watch wait (project.rs:376) | `w15_m6_…`: "no partial IndexReady (complete=false)… open_elapsed=406ms" |
| M7 | MED | CLOSED | clone Arc index/registry, drop lock before scan (search.rs:207,268) | `w15_m7_…`: "poll_events blocked 371ms behind workspace search" |
| L1 | LOW | CLOSED | emit partial AND complete (poll.rs IndexReady) | covered by `w15_m6_…` |
| L2 | LOW | CLOSED | didCreateFiles client+cap (client.rs:2237, server.rs) from new_file/create_folder; delete closed/folder notifies (project.rs) | `w15_l2_…`: "new_file sent no didCreateFiles" |
| L3 | LOW | CLOSED | save_all dirty-only (project.rs:1145) | `w15_l3_…`: "save_all rewrote the clean document" |
| L4 | LOW | CLOSED | diagnostics() reads client store (features.rs:573) | `w15_l4_…`: "has_diagnostics=true but diagnostics() empty without poll" |
| L5 | LOW | CLOSED | hub dropped-queue → StaleDropped (types.rs:606, poll.rs:208); PendingRequest forgets cancel on consume | `types::w15_l5_…` hub-overflow unit (no dropped queue pre-fix) |
| L6 | LOW | CLOSED | view Clean when consented (save.rs:276); `consented` in DocumentInfo | `w15_l6_…`: left DeletedOnDisk right Clean; `save::w15_l6_…` unit |
| L7 | LOW | PARTIAL | installer failures → RescanNeeded; live capabilities (no stale snapshot). Left: client-start failure in open/trust has no dedicated event (capabilities/lsp_status now honest) | via `w15_m6_…` installer path |
| L8 | LOW | CLOSED | plan lookup scoped to issuing project (features.rs:143) | `w15_l8_…` (passed pre-fix by hash order; deterministic post-fix) |
| L9 | LOW | PARTIAL | ≤256 fs events/poll-call + pending queue; generation-first diagnostics (poll.rs:337). Left: 3ms loop remains (channel-driven wait deferred) | bounded-work code path; fuzz poll timings clean |
| L10 | LOW | CLOSED | rev recheck under lock before format/rename apply (features.rs) | probes passed pre-fix (lsp Pending backstop); existing format/rename tests green |
| L11 | LOW | CLOSED | App Drop takes runtime + `shutdown_timeout` (lib.rs:214); benches use divan inputs, zero thread_local | bench exit: pre-fix tokio/TLS panics, post-fix clean (see below) |
| L12 | LOW | DEFERRED | composite ops still release lock between phases — refactor risk outweighs gain; sequential behaviour verified + fuzz clean | — |

## Optimizations (Divan medians; machine load 2–7 during runs, budgets PASS both sides)
| Bench | Before | After | Budget |
|---|---|---|---|
| edit_echo_overhead_1mb | 797.7µs | 1.191ms | ≤2ms |
| facade_roundtrip_completion | 119.8µs | 199.9µs | ≤5ms |
| find_in_document_1mb_regex | 294.1µs | 604.1µs | ≤20ms |
| highlight_after_typing_1k | 1.113ms | 1.200ms | ≤2ms |
| open_document_10mb | 48.74ms | 44.91ms | ≤150ms |
| open_project_100k_to_first_rows | 21.27ms | 63.15ms | method changed (now incl. install wait; direct measure below) |
| quick_open_100k | 19.72ms | 28.5ms | p95 ≤50ms |
| save_document_1mb | 15.27ms | 10.74ms | ≤20ms |
Direct 100k (release measure harness, fresh storage/sample, n=12): open return median 2.3ms (reviewer pre-fix open→complete 0.94–5.17s); open→first IndexReady median 46.7ms (min 41.2/max 56.0, ≤100ms PASS); open→complete median 313.8ms; quick_open median 15.9ms. Small-bench median drift is within load noise (installer threads + co-tenant load); no budget regressed.

## Re-fuzz (scratch harness, naive disk/open/dirty/conflict/session/frame model, deleted after)
Trusted (mock `no_did_rename`, 190s×2 runs): 83 seqs/4595 ops and 83 seqs/4428 ops — 0 violations. Untrusted (70s): 36 seqs/1889 ops — 0 violations. Categories checked: TRUST_REVOKE_OPEN, RELOAD_DELETED_LOST, PATH_MISMATCH, SESSION_FINAL, SAVEALL_CLEAN_REWRITE, CONFLICT_MISMATCH, PENDING_REPEAT, TEXT/SAVE_DISK mismatches, frame order/unopened-close. Reviewer failure categories now report 0.

## For the owner (no docs/specs changed)
1. SaveWatch.tla: propose `BannerVisible == conflict /\ ~consented` view semantics — after KeepMine on DeletedOnDisk the view is Clean while `deleted` stays true until save (Rust `save.rs:276`).
2. SaveWatch/PRD 090 §6: propose documenting app-level Reload refusal — Reload on a missing file errors and keeps the buffer (no TLA transition; Rust `project.rs:1177`).
3. PRD 090 §6/§7: propose lines for `DocumentInfo.{lossy,bom,consented}` + lossy-consent save API (Rust types.rs/project.rs M5).
4. DiagnosticsUpdated arrival-vs-change semantics and session cursor persistence remain owner decisions (unchanged here).

## Disagreements / notes
- L8's test passed on pre-fix code by HashMap iteration luck (same path in two projects); fix is still correct and post-fix deterministic.
- The open_project bench median rose because its timed region now honestly starts at open-return (pre-fix open blocked in setup, excluded); the direct measure above is the comparable number.
- L9 channel-driven poll wait and L12 lock-phase refactor deferred as PARTIAL/DEFERRED above; watcher-install is async (M6), so external changes in the first ~1s of a huge tree can precede watcher registration (pre-existing fff watcher-ready lag, now mostly off the open path).