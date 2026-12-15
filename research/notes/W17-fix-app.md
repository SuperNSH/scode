# W17-fix — close W16 review findings for app
| Status | Done — 8 CLOSED / 1 PARTIAL / 0 DEFERRED (0C/1H/2M/6L) |
| Owner | W17-fix-app agent |
| Last updated | 2026-12-15 |
| Depends on | `research/notes/W16-review-app.md`, `research/briefs/W17-fix-app.md` |
Env: `CARGO_TARGET_DIR=$HOME/cache/w15-app-target`, `TMPDIR=$HOME/cache/tmp`. Red proof: 8 new tests FAILED on pre-fix `src` (7 integration + format unit; assertions below), L5 compile-red (no counter/API pre-fix). Gates: fmt/clippy `-D warnings`/rustdoc `-D warnings` clean (`-p scode-app`); app suite 41 integration + lib + ignored real-server PASS; workspace **625 passed / 0 failed / 4 ignored**. Deps depth-1 unchanged (10): `cargo tree -p scode-app --depth 1` = doc/index/languages/lsp/proto/search/syntax/workspace + tokio/parking_lot/regex.

| # | Sev | Verdict | Fix (file:line) | Regression test + pre-fix failing assertion |
|---|---|---|---|---|
| H1 | HIGH | CLOSED | Cascade by live trust + shutdown all taken clients (project.rs:774); `live_client`/`project_live_trusted` gate every client-use site (state.rs:115,123; features.rs lsp_for/diagnostics/status; lib.rs forward; project/poll sites); attach rechecks live trust under lock, dropped client shut down (project.rs:498,696; lib.rs:209) | `w16_h1_nested_revoke_…`: "nested capabilities still report lsp after parent revoke" |
| M1 | MED | CLOSED | Cancel gates pre-apply only; applied rename/format deliver Ok + forget cancel so poll = Completed (features.rs:878,917,985,1032) | `w16_m1_cancel_during_rename_apply_…` + unit `w16_m1_cancel_during_format_apply_…`: "cancel during apply converted the applied … to Err(Cancelled)" |
| M2 | MED | CLOSED | Reload builds replacement from first-read bytes, exactly one read (project.rs:72,92,1274) | `w16_m2_reload_second_read_fault_…`: "reload failed on second-read fault" (Io injected) |
| L1 | LOW | CLOSED | Pin only apply-phase errors (`in_apply`); server-phase keeps issue rev → StaleDropped (features.rs:898,1013) | `w16_l1_stale_server_error_…`: "stale server error (format) surfaced as Completed … stale=false" |
| L2 | LOW | CLOSED | `persist_session_locked` after watcher rename re-path (poll.rs:102) | `w16_l2_watcher_rename_persists_session_…`: "session still holds the old path … (tabs=[])" |
| L3 | LOW | CLOSED | Installer reconciles open docs (`Modified` replay) right after watcher install (project.rs:453) | `w16_l3_external_write_at_index_ready_…`: "external write at IndexReady-complete was missed permanently (text still v1)" |
| L4 | LOW | CLOSED | Recheck project open before returning search results (search.rs:268,306,338) | `w16_l4_search_after_close_fails_…`: "search_workspace returned Ok(400 matches) after its project was closed" |
| L5 | LOW | CLOSED | Second-level overflow counted, surfaced as `AppEvent::CompletedOverflow{dropped}` (types.rs:405,601,640; poll.rs:214) | `types::w16_l5_hub_second_level_overflow_counted`: overflow=5 at 2×4096+5 pushes (no API pre-fix) |
| L6 | LOW | PARTIAL | Measured answer below; code fix is in `scode-index` (publish before pre-count walk), outside this brief's crates — deferred with exact proposal under Owner | direct measure harness (fresh vs warm, n=12×2/mode) |

## Optimizations (Divan medians, before = pre-fix HEAD, after = this commit; budgets PASS both sides)
| Bench | Before | After | Budget |
|---|---|---|---|
| edit_echo_overhead_1mb | 1.190ms | 1.223ms | ≤2ms |
| facade_roundtrip_completion | 209.9µs | 249µs | ≤5ms |
| find_in_document_1mb_regex | 667µs | 620.6µs | ≤20ms |
| highlight_after_typing_1k | 1.279ms | 1.287ms | ≤2ms |
| open_document_10mb | 54.14ms | 44.75ms | ≤150ms |
| open_project_100k_to_first_rows (Divan, warm storage, excl. open) | 40.46ms | 39.02ms | ≤100ms |
| quick_open_100k | 31.08ms | 32.73ms | p95 ≤50ms |
| save_document_1mb | 10.8ms | 11.02ms | ≤20ms |
No bench regressed >20% (facade +19% is within its 5.2ms-slowest outlier noise; loads 1–6 during runs).

## L6 measured answer (direct harness, 100k fixture, poll 2ms, first = first IndexReady with files>0)
Two runs/mode, n=12 each, loadavg ~6: fresh-storage first-rows p50 77.1ms/133.3ms, warm-storage (same storage reused) p50 112.8ms/107.5ms; pooled p95 ≈165–190ms both modes; open-return p50 2.3–6.3ms; complete p50 360–761ms; first==complete same event 0/48 (partial is delivered separately at 100k). Conclusions: (1) storage warmth is NOT the lever — `scode-index` runs its pre-count/supplement walk unconditionally on every open (`fff_engine.rs:344`), so fresh≈warm within load noise; page-cache/load dominates. (2) The structural floor is that walk: no index exists to publish until `open_best` returns, so first rows cannot beat ~one full tree walk (~50–70ms unloaded, ~110ms at load 6). (3) W16's 346ms/p95-1006ms direct numbers are not reproduced; Divan (warm, excl. open) median is 39.02ms. Proposed budget method (Owner): state first-rows ≤100ms as p50, warm page cache, loadavg declared, poll ≤5ms, first=files>0 event — met unloaded (Divan 39ms), marginal at load 6 (p50 ≈110ms, p95 over) — and track fresh-first-open separately.

## Re-fuzz (scratch harness, naive disk/open/dirty/conflict/session + trust/cancel/search-close probes, deleted after)
Trusted 180s (seed 1001): 316 trials / 1461 ops — **0 violations**. Untrusted 180s (seed 4004): 426 trials / 1579 ops — **0 violations**. Total 742 trials / 3040 ops / 0 panics. Per phase that failed in W16 (CLEAN_TEXT_DISK_MISMATCH ×1/mode → L3 window) now 0. Included reviewer probes: nested-project revoke (parent grant → revoke → caps/completion must refuse), cancel-during-apply (FS-gated rename validation + random-delay format, cancel AND revoke-thread variants; invariant: never Err(Cancelled) over mutated text), second-read fault (fail read #2 armed; exactly-one-read + buffer kept). Harness note: nested opened `UseStored` (P4 shape); an explicit child `Untrusted` decision legitimately beats the parent grant and was excluded after diagnosis.

## For the owner (no docs/specs changed)
1. PRD 100: add the first-rows method line from L6 above (p50, warm page cache, load declared, poll ≤5ms, first = IndexReady files>0); report fresh-first-open separately.
2. `scode-index` (ADR-0010 follow-up): split `open_best` into two phases — construct/publish the picker first, run cap pre-count + supplement in background with cap enforced by the existing monitor — so app first rows precede the walk. App side needs no change beyond consuming the earlier publish.
3. PRD 090 §11: state revoke cascade semantics implemented here — revoking a root cascades by live (longest-prefix) trust: projects granted only via the revoked ancestor lose their client; a project with its own longer trusted decision keeps it.
4. PRD 060: state cancel is pre-apply only — once rename/format edits land they always deliver Ok/`Completed`; late cancel is a no-op for that request.
5. API docs (PRD 090 §3/§4): document new `AppEvent::CompletedOverflow { dropped }` (hub second-level loss counter).

## Disagreements / notes
- L6: I disagree with the storage-warmth confound as primary explanation (measured fresh≈warm; walk is unconditional, load dominates). Code optimization deferred to `scode-index` scope, hence PARTIAL not CLOSED.
- H1 attach race has no deterministic public-API repro (Client::start window is µs; reviewer widened it by holding the lock). Fixed by under-lock recheck + shutdown of dropped client; red proof is the deterministic nested-revoke test above, race itself covered by fuzz revoke-during-gated-apply trials.
- L1 test uses slow-init + short request timeout as the server-phase error oracle (mock has no error script; avoided editing `scode-lsp`).
- Brief scope parentheticals naming lsp M3/M4 / workspace L6 / syntax+ws-index examples do not match W16-review-app findings; all W16-app findings were in `scode-app` and no other crate was edited.
