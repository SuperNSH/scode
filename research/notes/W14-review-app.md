# W14-review — first audit of scode-app (headless application core)
| Status | Done — **CHANGES NEEDED** (0 critical / 3 high / 7 medium / 12 low) |
| Owner | W14-review-app agent |
| Last updated | 2026-12-15 |
| Depends on | `research/briefs/W14-review-app.md`, `research/notes/W13-app.md`, PRD 030 §2/4/6, 040 §5/9, 060 §4–9, 090 §6/10/11 |
Method: read all `crates/scode-app/src/*`, tests, benches and the bd544e4 enabling diffs (scode-lsp mock/file-ops, scode-workspace `delete_folder`); reran suites/probes/fuzz below. Scratch probe crate + custom delayed mock under `$HOME/cache/w14-app` (deleted after); no code changed.
Tests rerun: `cargo test -p scode-app -p scode-lsp -p scode-workspace --no-fail-fast` PASS (app 12, lsp 53+3+33, ws 100); `cargo test --workspace` **555 passed / 0 failed / 4 ignored** (as claimed); clippy `-p` 3 crates `--all-targets -D warnings` clean; ignored real rust-analyzer PASS ×2 (app first diagnostics 1.42s ≤3s, lsp real PASS); TLC **5/5** (`tools/tla/run.sh`, jar from `$HOME/fo/gpui-starter/target/tla2tools.jar`).
## Claims re-verified
| Claim | Verdict | Evidence |
|---|---|---|
| 555 workspace tests; clippy clean; tree depth-1 = W13 list, no nsh/tree-sitter direct | VERIFIED | Reruns above; `cargo tree -p scode-app -e normal --depth 1` exact; `#![forbid(unsafe_code)]`/`deny(missing_docs)` lib.rs:1-2 |
| Every brief API method exists/typed/documented; binding-table rows have tests | VERIFIED* | Pub-fn diff vs W13 brief list complete (extras: `has_diagnostics`, `lsp_status`, `resolve_conflict`); signature deltas documented in W13 (`delete_file` +`DirtyPolicy`, `undo_boundary(doc)`, search outcome structs); exceptions → findings |
| Editor ownership: app never owns text; `apply_edits`→`apply_local`+returned edits; echo reconciles; undo no-op | VERIFIED | project.rs:236-244,827-854,986-992; committed apply_edits test tests/app.rs:1051-1084; fuzz: 0 echo/mirror violations in 151 apply_edits + 127 replace ops |
| Staleness: async results carry `(DocHandle,Revision)`, stale dropped never surfaced | VERIFIED* | poll.rs:177-202 double-check (task + poll); probes format/rename-stale PASS (StaleDropped, text untouched); fuzz 0 STALE_SURFACED/CANCEL_IGNORED — residual windows → M2/L10 |
| Trust at open: untrusted → no spawn, Permission on features, caps all-false | VERIFIED | project.rs:273-288, features.rs:441-463; Client::start gate client.rs:760-765; committed lifecycle test tests/app.rs:375-395 — revoke-while-open → H1 |
| Session: tabs persist/restore, corrupt → `recovered:false`, first-open `recovered:true` | VERIFIED | Probe first-open PASS; committed tests/app.rs:964-1049; fuzz final-session matched except folder-rename cascades (H3) |
| Encoding/EOL preserved on save (UTF16LE-BOM+CRLF) | VERIFIED* | Committed tests/app.rs:1086-1122 — lossy path → M5 |
| Server plan containment: outside-root edit rejected wholly | VERIFIED | Probe rename_outside: planner PathPolicy (scode-lsp features.rs:445-493,761-811) → Permission, outside+open unchanged; app-side recheck is defence-in-depth only (L8) |
| `poll_events`: one batch/call, timeout-bounded, queued+completed+watcher+diagnostics coalesced | PARTIAL | Structure poll.rs:159-367 as documented; timeout soft under queued work + 3ms loop → L9; overflow behaviour → L5 |
## Findings
### HIGH (3)
H1 `revoke_trust` does not stop an open project's LSP (project.rs:566-576 only updates store; `capabilities()` doc admits snapshot project.rs:578-585). Probe+fuzz (20×): after revoke `capabilities().lsp=false` yet `completion()` issues and completes. PRD 090:174 requires immediate revocation. Fix: clear `proj.client`+`trusted`, shutdown client, cancel pending; make `lsp_for` consult live trust.
H2 `reload_document`/`resolve_conflict(Reload)` close first, read second (project.rs:895-907): missing/deleted file → Err **and doc+buffer gone** (probes p4/p16; fuzz 16×). Fix: read/build replacement first (or restore old entry on failure); Reload on DeletedOnDisk must keep buffer (PRD 090 §6 Save-as/Close).
H3 Folder rename/delete leaves descendant docs at stale paths: re-path filters exact `path==from` only (project.rs:692-712; watcher poll.rs:38-58 same). Probe+fuzz (10 seqs): doc stays `sub/a.rs` after `sub→sub2`, session restore then drops tab, save resurrects old tree. Fix: prefix-repath all docs under renamed dir (+LSP URIs), or refuse folder rename with open descendants.
### MEDIUM (7)
M1 `PendingRequest` is one-shot: `try_result`/`wait` consume the mpsc (types.rs:443-456). Probe: `try_result=Some(Ok)` then `wait=None`; post-disconnect `try_result` can yield bogus internal "task dropped". Fix: cache result in `Mutex<Option<…>>` inside PendingRequest; repeat polls return cached value/`None` while pending.
M2 Symbol rename partially applies and poll masks it: rollback covers closed files only, `EditOpen` no-op (features.rs:250-277, comment :70-75); Err branch sets `effective_rev=issue_rev` (:704-713) so poll drops as StaleDropped (poll.rs:187-193). Probe (sibling in read-only dir fails): open text left `RENAMEDbc`, outcome StaleDropped. Fix: inverse-edit rollback for open docs (PRD 060 §6) or validate writability pre-apply; surface apply errors as Completed(Error).
M3 `did_rename_files` repoints sync mirror unconditionally (client.rs:2035-2063, `rename_uri` even when `sent=false`): app fallback then closes by doc_id → didClose with **new** URI never opened (probe p17 frame log). Fix: only repoint when notified, or add close-by-old-uri; add fallback-path test (mock without fileOps caps).
M4 `DocumentSync::rename_uri` mutates `st.uri` before the held-URI conflict check and returns Err with corrupted state (sync.rs:609-632). Probe: rename A→B-held-by-other errs but `uri_of(A)=B`. Fix: conflict-check before mutating (validate first, then mutate under locks).
M5 Lossy documents can never be saved and UI cannot tell: `save_locked` hardcodes `encode_checked(…,allow_lossy=false)` (project.rs:192; encoding.rs:991-998) and `DocumentInfo` has no `lossy`/`bom` field (types.rs:105-130). Probe (damaged UTF16LE): save → E_ENCODING forever, no consent API. Fix: expose `lossy` in DocumentInfo + consent parameter on save.
M6 `open_project` blocks on `index.watch()` under the state lock (project.rs:296-298 inside lock :266-315): watch_call measured 838–952ms standalone (scan itself complete ≈236ms); App open 0.94–5.17s load-dependent, first IndexReady always `complete=true` — first-rows <100ms (PRD 090 §4) unobservable, W13 bench excludes open time via `with_inputs` (app_bench.rs:126-152). Fix: install index/workspace watchers after releasing lock (background thread), emit partial IndexReady from poll.
M7 `search_workspace`/`structural_search` hold the app mutex for the entire synchronous scan (search.rs:208-222,232-256): poll/events/all other ops stall for multi-second 100k searches. Fix: clone `Arc<dyn FileIndex>`+root, drop lock before scanning (requires `Arc` index in ProjectState).
### LOW (12)
L1 IndexReady partial/complete coalesced by `else if` for slow pollers (poll.rs:237-253): single `complete=true` event, never the documented pair (probe p13; also moot at 100k via M6).
L2 File-op notifications incomplete vs advertised caps: `delete_file` notifies didDeleteFiles only when a doc was open (project.rs:755-782; probe p5 closed-file delete silent); no didCreateFiles sender for `new_file`/`create_folder` (grep: none in app/client) while initialize advertises all fileOperations true (server.rs:918).
L3 `save_all` rewrites clean docs too (project.rs:865-889 admits "(and clean, rewritten)"; probe p7 + fuzz 72 occ): spurious writes/mtime/watcher churn. Fix: dirty-only (report already distinguishes).
L4 `diagnostics()` is poll-refreshed only (features.rs:431-439 vs live `has_diagnostics` :411-429; updated solely in poll.rs:338-352): probe has=true with diagnostics() empty pre-poll. Fix: read client store directly like has_diagnostics.
L5 Completed-overflow silent loss + cancel leak: hub drops oldest past 4096 with no StaleDropped (types.rs:477-493); cancel flags forgotten only when poll drains them (poll.rs:186) — wait-only callers leak one entry/request (features.rs:338-343).
L6 KeepMine consent invisible for DeletedOnDisk: workspace `keep_mine` clears `conflict` but not `deleted` (save.rs:220-225,276-284) so banner persists post-consent; `DocumentInfo` lacks `consented` (fuzz CONFLICT_MISMATCH 9× explained). Expose consented or clear view on KeepMine.
L7 Silent `.ok()` in open/trust paths: watcher, index_watch, client creation failures swallowed (project.rs:297-298,323-324,536) — no RescanNeeded/LspStatus; `capabilities()` can claim lsp=true with no client.
L8 `apply_plan_locked` finds open docs by path across **all** projects (features.rs:92-96): nested/overlapping projects can pick the wrong project's doc (version check mitigates only when versioned).
L9 `poll_events` timeout is a floor, not a bound, when work is queued: lock held through watcher read/decode/resync (poll.rs:18-23,103-151) and 3ms sleep loop re-stats indexes + re-clones diagnostics per doc per iteration (:365,209,338).
L10 `format_document` has no app-level rev recheck under lock before applying (features.rs:748-780); today backstopped by scode-lsp Pending rev guard (client.rs responded_at/current_rev) — probes PASS, residual race window only.
L11 Bench-harness TLS teardown panics: thread_local `App`s (app_bench.rs:196-363) dropped at exit print tokio park/TLS panics (exit still 0); `App::drop` catch_unwind covers `block_on` (lib.rs:204-210) but Runtime field drop after it is outside. Don't hold App in TLS; explicit runtime shutdown in Drop.
L12 Composite ops release the lock between phases (open/close/reload/new_file: project.rs:266/320/329/339,403/434,896/902/905,596/603): concurrent interleavings can dodge dirty-policy/open checks (code evidence; sequential behaviour verified).
## Fuzz (scratch, 331s, deleted) + directed probes
Differential fuzz (custom delayed mock, tempdir model: disk/open/dirty/conflict/session + frame log): **71 seqs, 2,653 ops, 0 panics**; issued 166 (completed 121, stale-dropped 65). Violations: TRUST_REVOKE_OPEN 20, RELOAD_DELETED(doc+resolve) 16, PATH_MISMATCH 10 (+SESSION_FINAL cascade 10, same seqs), CONFLICT_MISMATCH 9 (→L6), SAVEALL_CLEAN_REWRITE 72 (soft). Zero: mirror/dirty mismatch, STALE_SURFACED, CANCEL_IGNORED, frame-order (didOpen<didChange↑<didClose, none after shutdown/gen, no dup didOpen), stray `.scode-tmp-*`, leaked mock (shutdown+exit every seq), save disk mismatch.
Directed probes (18): 5 pass (first-open session, format-stale, rename-stale-unversioned, rename-outside, close-with-inflight-rename writes nothing) / 13 fail → findings above (pending-repeat, revoke, folder-rename, reload-deleted ×2, delete-closed-notify, lossy, save_all-clean, IndexReady-pair, diagnostics-no-poll, sync-rename-uri, rename-fallback-uri, rename-partial).
## Benches (Divan rerun, release; W13 medians in parens)
| Bench | Rerun median | Budget | Verdict |
|---|---|---|---|
| `edit_echo_overhead_1mb` | 780.5µs (809.9µs) | ≤2ms | PASS |
| `facade_roundtrip_completion` | 140.9µs (115.2µs, +22% flag) | ≤5ms | PASS |
| `find_in_document_1mb_regex` | 322.1µs (312.7µs) | ≤20ms | PASS |
| `open_document_10mb` | 45.13ms (42.71ms) | ≤150ms | PASS |
| `open_project_100k_to_first_rows`* | 13.67ms (9.83ms, +39% flag) | ≤100ms | PASS* (method excludes open; see M6) |
| `quick_open_100k` | 18.27ms median (6.18ms, +195% flag) | p95 ≤50ms | PASS by direct measure below |
| `save_document_1mb` | 12.49ms (10.45ms, +20%) | ≤20ms | PASS |
Direct 100k measures (release, this audit): full index-ready via App = open→complete event 0.94–5.17s (load-dependent; `open_best` 25–46ms + stats-complete ≈236ms standalone, remainder is sync `watch()` M6) vs ≤2s warm — PASS unloaded, FAIL under load; `quick_open("main rs",20)` **p95 7.32ms, median 5.31ms, max 10.03ms (n=200)** PASS ≤50ms (debug-profile first attempt 285ms median was a profile artifact, discarded). Machine load 2.5–12 on 6 cores during reruns (parallel agents) inflates medians — flags above are environmental (code identical to W13 HEAD), budgets still met.
## Ranked remaining optimizations
1. Async watch install in `open_project` (M6 fix): measured `watch()` 0.84–0.95s blocking under lock; deferring enables partial IndexReady + <100ms first rows (est. from sub-step timings).
2. Drop app lock before workspace/structural search (M7): unblocks poll during scans (est., code-evident; needs `Arc<dyn FileIndex>` refactor).
3. Channel-driven `poll_events` wait (hub condvar/channel) replacing 3ms loop + per-iteration index stats/diagnostics clones under lock (L9; est. idle CPU, unmeasured).
4. Dirty-only `save_all` + skip original-read for clean saves in `save_locked` (project.rs:170; L3) — saves one full read+write per clean doc (est. from save bench split).
5. Incremental syntax sync via `scode_syntax::Document::edited` instead of full reparse on first query after edits (features.rs:27-40; W13 note stands, unmeasured here).
## Owner notes
- Bridge (`ext/scode-native`) should consume `poll_events` Completed results until M1 is fixed, must not call `search_*`/`open_project` on the UI thread (M6/M7), and must not hold `App` in TLS (L11).
- Decide and document: DiagnosticsUpdated arrival-vs-change semantics (W13 miss stands, cf. L4); `consented`/`lossy` visibility (M5/L6); advertised fileOperations caps vs implemented notifications (L2/M3).
- `apply_code_action` still returns no edits (verified features.rs:873-891; `CodeActionOut` lacks edit/command payloads) — bridge must execute command actions itself until the type grows.
- Session persists tab paths only (lib.rs:245-274; no cursor/scroll state in DocEntry): Editor/bridge must supply selection persistence if PRD 090 §10 cursor restore is required.
- Unused-workspace-dependency warning for `scode-app` (Cargo.toml:34) still emitted at bench build (W13 brief-mandated entry; harmless).