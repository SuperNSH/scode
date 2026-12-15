# W31 — w31-fix-app: scode-app perf rows, L6 first-rows, and two contract fixes

| | |
|---|---|
| Status | complete (8/8 rows shipped, 0 reverted; red-first per row) |
| Owner | w31-fix-app |
| Last updated | 2026-12-15 |
| Depends on | research/briefs/W31-fix-app.md; research/notes/w29-perf-app.md; w29-bind.md; w29-uiready.md; w29-perf-ws-index.md (O4); probes research/probes/w29-perf-app/ |

Method/env: worktree scode-wt-w31-fix-app @ HEAD 90a24a0, branch opt/w31-fix-app; every shell exported PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin, TMPDIR=$HOME/cache/tmp, CARGO_TARGET_DIR=$HOME/cache/w31-fix-app-target (probe/fuzz own targets), CARGO_BUILD_JOBS=5; never /tmp, never two cargo builds; --release for numbers. Loads (1-min): probe before 1.5, after ~9; harness before 2-3, after 7-8; workspace ~3-5. p50s are load-inflated after; allocs/mins are the primary evidence. Probe: W29 probe copied to $HOME/cache/w31-probe (path deps repointed), sync mode before/after. Scope: crates/scode-app/** + this note; Cargo.lock +2 edges (memchr, proptest from already-pinned workspace pins, W30-lsp precedent); no docs/specs/root pins changed.

## Findings (fix -> test -> red assertion quoted on pre-fix code -> before/after)

| Row | Fix (file:line) | Test (file:line) | Red assertion (pre-fix) | Before -> after (probe/test, load) | Guards run |
|---|---|---|---|---|---|
| A-O1/U4 | features.rs:147 single-pass DeltaCursor (:27), evolving fallback (:100) for non-ascending | w31_perf.rs:184 alloc+batch99; features.rs:2612 proptest vs evolving oracle | "document_edited 1-char on 10k-line doc allocated 1076170 bytes (bound 900000)" | document_edited p50 454.4us/1,076,448B -> 80.6us/539,569B; apply_edits 437.2us -> 46.7us (load 1.5->9); probe batch99 v0 39.9ms -> v4-replica 1.9ms; test batch99 <10ms green | w14 incremental==fresh 200-seq + proptest 256 cases vs oracle (pass) |
| A-O2 | search.rs:89 IncrementalLineCol, find_locked :136, replace loop reuses it | w31_perf.rs:251 ranges (multi/CJK) + timing | "find_in_document on CJK doc best 14.48225ms (bound 12ms)" | find_regex 10MB p50 4339us -> 2719us, min 3854 -> 2394us (load 1.5->9); FIND_INC_VERIFY equal pre/post | existing find/replace tests; CJK utf16 ranges exact |
| A-O3 | project.rs:188 save_locked reads original only when dirty | w31_perf.rs:324 clean-save alloc + dirty-backup guard | "clean save allocated 3781560 bytes (bound 3500000)" | clean save bytes_op 3,783,328 -> 2,168,342 (probe; load-independent) | backup_before_first_write_keeps_original_snapshot (workspace suite); dirty-save backup asserted in test |
| A-O4/B1 | types.rs:619 PollNotify condvar; poll.rs:609 poll_events blocks on it (timeout=0 non-blocking; doc comment states bridge frame-loop vs Promise-await) | w31_perf.rs:375 voluntary switches; poll.rs:1132 hub-push wake unit | "voluntary context switches over 2s idle poll window: 621 (bound 10)" | idle poll voluntary/500ms 154-159 + 776-801 allocs -> 1 + 11 allocs; poll_zero p50 32.0 -> 32.7us (floor) | poll w26 module + app poll tests (62 integration pass) |
| A-L6 | project.rs:418 IgnoreIndex placeholder published at installer start; :463 atomic swap to open_best engine (ptr_eq), :595 stays live on fff failure; no IndexReady re-emit (doc on open_project) | w31_perf.rs:418 first IndexReady engine + swap-to-fff via quick_open source | "first IndexReady (files=20000) reported Some(Fff) after 85.385633ms" (left Some(Fff), right Some(Ignore)) | direct timing (100k fixture, fresh storage/rep, Trusted, poll 2ms, n=5): first-rows p50 82.9ms (W27 same-method before) -> 16.1ms p50, min 9.2ms (load ~8); target <=40ms met | quick_open/search correctness in test (rows before/after swap); IndexReady partial/complete pair preserved |
| A-B2/U5 | features.rs:809 revision-keyed folds cache (state.rs:139), :835 folds_in = cached full folds clipped to intersecting range | w31_perf.rs:501 second-call timing + folds_in clip + edit-invalidation (+1 fold after append) | "second folds call best 4.672253ms (bound 1ms; brief target <=0.1ms)" | second folds best 4.67ms -> <1ms bound green (cache hit = one Vec clone of 2001 ranges; exact after-p50 not instrumented); folds_in viewport <1ms bound green | folds equality vs first walk; stale-cache append guard |
| A-O6/U7 | lib.rs:286 500ms rate limit + dirty flag, write_session_locked :326, flush on close_project (project.rs), Drop (lib.rs), before session read (project.rs), due-flush in poll (poll.rs) | w31_perf.rs:593 session-file tab count during 20 rapid opens + close flush | "session file lists 20 distinct tabs after 20 rapid opens in 40.36ms (bound 3)" | probe 120 opens: 2049us/open, 336 allocs, 68,228B/open, session JSON 29,697B rewritten/open -> avg110-120 37us/open, 20.2 allocs/open avg, session file 763B (1 leading write; rest dirty) | session_restore_after_new_app_and_corrupt_recovery (integration suite pass) |
| U6 | project.rs:873 trust() resets last_diagnostics_generation=0 for the project's docs when a fresh client attaches | w31_perf.rs:664 revoke->trust->publish (waits via diagnostics() without polling, then requires gen>=1 non-empty event) | "fresh client first publish after revoke->trust delivered no DiagnosticsUpdated (generation suppressed)" (15s window) | after: DiagnosticsUpdated delivered, test 0.90s | diagnostics arrival contract; mock default script publishes once per didOpen |

## Harness (scode-bench, --release; scenarios bypass app layer except as noted; loads before 2-3 / after 7-8)

| Scenario | Before p50 (x1) | After p50 (x2) |
|---|---|---|
| observe_typing_10k_lines | 0.0226ms | 0.0281 / 0.0227ms |
| quick_open_100k | 9.66ms | 10.70 / 13.04ms |
| index_100k_warm | 327.5ms | 418.8 / 391.9ms |
| workspace_save_1mb | 5.47ms | 5.94 / 4.47ms |

All after deltas are load-explained; allocs/op identical before/after (index 934,637 vs 934,6xx; save 4.00) — no harness regression from app changes (bench does not link scode-app).

## Verification

- Fuzz (scratch operation-model crate $HOME/cache/w31-fuzz, naive path/mirror/disk/dirty/deleted+changed/consented model, settle-quiescence after every op, restore check per trial): seed 20261215 17 trials/578 ops 0 violations 166.7s; seed 777001 17/578 0 violations 167.9s (load ~3-9). Op mix per seed includes edit/save/ext-write/ext-delete/recreate/ext+api rename/folder-rename/KeepMine/Reload.
- cargo test -p scode-app --all-targets: lib 13, integration 62, w31_perf 9, real_server 0+1 ignored; --ignored: real-server 1 passed.
- cargo clippy --workspace --all-targets -- -D warnings: exit 0 (2 pre-existing manifest unused-workspace-dep warnings only). cargo fmt --all -- --check: clean.
- cargo test --workspace --no-fail-fast: 712 passed / 0 failed / 5 ignored = 701 at HEAD + 11 new (w31_perf.rs 9 incl. mock entry, features proptest 1, poll wake unit 1).

## For the owner (exact amendment texts; no docs changed here)

- docs/prd/090-workspace-io.md §10: replace "Save debounced 500 ms and on quit" with "Save at most once per 500 ms quiet window, synchronously on project close, on app drop, and before any session read (measured W31: 120 opens 2049us->37us/open after the first)".
- docs/prd/100-performance.md §2: add row "| Idle poll waiting (app, no events) | 0 wakes/s | <=1 wake per event batch | merge |" (W29 text; W31 measured 1 voluntary switch per 500ms timed-out poll, 0 while blocked).
- docs/prd/080-ui-nsh.md §3/4: add "poll_events(0) is the only sync poll export (frame loop); poll_events(timeout>0) blocks on a condvar until notified or deadline (bridge Promise await); watcher/index/LSP-store events without a wake hook are sampled on wake/deadline".
- docs/prd/090-workspace-io.md §13 first-rows row: keep <=100ms and define method "fresh storage per rep, Trusted, poll 2ms to first IndexReady" (W31 after: p50 16.1ms load ~8 vs 82.9ms before same method).
- docs/prd/030-architecture.md §5: append to the keystroke line "input-edit conversion is single-pass over the pre-edit text (no evolving clone; document_edited 1-char @538KB p50 81us measured W31 at load ~9)".

## Disagreements, with evidence

- Quiet-box baselines already met three brief targets before any fix (find_regex p50 4.34ms < 4.5ms, v0 1-edit 408us < 450us, clean-save 3.78MB < 3.8MB) because W30 landed SWAR coords; reds therefore used amplifiers (alloc bytes, batch-99, CJK 10k-match timing) — after numbers improve on every row regardless.
- O5 (derive InputEdits from mirror rope coords before apply_local, no text materialization) not shipped: shipped the brief's primary single-pass-on-pre_text variant; callers still materialize pre_text (shadow.text() ~16-25us @538KB). W29 left O5 unmeasured (DEFER); prototype only if a future wave needs the clone gone.
- folds_in semantics chosen = cached full folds clipped to intersecting ranges (same-by-construction as full walk clipped); a cold folds_in pays the full walk once per revision instead of syntax folds_in(range) segment scan.
- Poll wake completeness: hub completions and lifecycle events notify immediately; watcher batches, index stats and LSP diagnostics/status have no wake hook into the app and are sampled on wake/deadline (latency <= caller timeout for those sources).
- Fuzz first runs (no setup wait) stranded early renames in the spawn-to-watch gap (first counter-op renames at old path + DeletedOnDisk, trials 6/7/11 seed1): pre-existing W18-M2 residual window, not introduced here (watcher install order unchanged apart from ~1ms placeholder publish); harness now waits index-complete + 1.5s quiescence after open (as W25-W27 settle presupposed) and both seeds are clean. Two harness model bugs found/fixed en route (folder-rename filename, ext_delete on missing file, deleted_on_disk dirty transition) — scratch only, not app defects.
- Probe INDEX10K wait reports complete=false files=0 identically before and after (probe fixture/index anomaly, pre-existing); L6 evidence is the direct timing probe + integration engine assertions instead.
- New crate deps memchr + proptest are already-pinned workspace deps (root pins unchanged; Cargo.lock +2 edges) following the W30-lsp memchr precedent — flagging here per brief.
