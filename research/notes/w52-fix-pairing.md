# W52 — `w52-fix-pairing`: late content-hash pairing; `w18_m2` under load (mechanism corrected, red-first)

| | |
|---|---|
| Status | DONE — P1, P2 closed (+1 found-and-fixed: W52-X1); 0 partial, 0 deferred, 0 reverted |
| Owner | w52-fix-pairing agent (orchestrator t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/briefs/W52-fix-pairing.md`, `research/notes/w46-fix-app.md`, `research/notes/w51-fix-app.md`, `research/notes/W25-fix-app.md`, `research/notes/W27-fix-app.md`, `specs/tla/SaveWatch.tla`, base `42e8b40` |

Guards: `CARGO_TARGET_DIR=$HOME/cache/w52-fix-pairing-target`, `TMPDIR=$HOME/cache/tmp` (TLC via `-Djava.io.tmpdir`), `CARGO_BUILD_JOBS=3`,
every cargo gated on no sibling cargo/rustc and ≥ 3 GiB `MemAvailable` (observed 6.1–6.5 GiB; one 17 min wait behind a sibling's
`cargo test --workspace`), one cargo at a time, no subagents. Logs `$HOME/cache/w52-logs/*.txt` (scratch, not committed; lines quoted).

## The brief's P1 premise is wrong — measured, not assumed

The brief's red-first injection (`process_fs_event(Removed(a))`, clock past the window, `process_fs_event(Created(b))` with identical
bytes → "today stays DeletedOnDisk") is **green on pre-fix code**. The app has no pairing window: the `Created` handler in
`process_fs_event` already pairs a deleted-flagged doc by content hash + parent/name + file identity at any elapsed time
(`crates/scode-app/src/poll.rs` pre-fix `:451-487`). Pre-fix run of the brief's exact injection (HEAD `42e8b40` + tests only,
`red-prefix-run.txt`): `w52_late_pairing_removed_then_created_beyond_window_repaths_clean ... ok`. Only the dirty-since control was red:
`w52_late_pairing_refuses_doc_edited_since_deletion` → `left: ".../proj/b.rs" right: ".../proj/a.rs"`.

What actually fails under load (traced with a temporary env-gated `W52TRACE` in `Watcher::convert`, `Watcher::with_timeout`,
`process_fs_event` and the installer, since removed): **the rename is never announced at all** — it lands after the index is
published (`IndexReady complete` fires) but *before* the `scode-app-watch` thread has registered the inotify watch. The install-time
replay then finds the doc's path missing and marks `DeletedOnDisk` with no later event to pair with → permanent.

| run (pre-fix, 16 CPU hogs + whole `app` binary in parallel) | evidence |
|---|---|
| `repro-full13.txt` → `w24_m1_offer_cleared_on_external_rename_regression` FAILED `setup: external rename never re-pathed the doc` | `…987 installer placeholder published` · `…079 watcher-new thread start` (92 ms starved) · `…086 watch registered + cache walk done` · `…164 installer replay done … events [Conflict { DeletedOnDisk }]` · **no `Both`/`From`/`To` for the rename ever** · `…294 raw Access(Open) …/renamed.rs` (watch alive, sees later reads only) |
| `repro-full1.txt` → same test, same signature | `…271 replay done … [Conflict { DeletedOnDisk }]`, no rename event, `…377 Access(Open) …/renamed.rs` |
| `repro-full8.txt` → `w18_m2` passed by 18 ms | `…089 installer best index published` (= IndexReady complete, the test's rename trigger) **before** `…107 watch registered + cache walk done` |

So `w18_m2`'s "path stuck at a.rs, conflict DeletedOnDisk" is the spawn-to-watch residual window already noted in `w31-fix-app.md`
("stranded early renames in the spawn-to-watch gap"), not a split `Removed`/`Created` emission. The proposed fix (pair on a later
`Created`/`Renamed`-to event) cannot help: there is no later event. The 60 s deadline (`adb1195`) only hides it.

## Rows

| id | fix (file:line, final tree) | regression test: red on pre-fix → green |
|---|---|---|
| P1 | **Late pairing by content, event-driven**: the pairing routine (`Created`, `Renamed`-to fall-through, lone-`Removed` rescue; dir + file forms) keeps today's rules when the `Removed` that flagged the doc is in the **same watcher batch** (`late_pair_allowed`, `poll.rs:37`; batch ids threaded through `process_fs_event(…, batch, …)` `poll.rs:295`, `pending_fs_batch` `state.rs:653`, `fs_batch_seq` `state.rs:712`, `deleted_batch` `state.rs:600`; `poll.rs:936`, `project.rs:792`, `intel.rs:849`). Across batches (or when the deletion was observed by the replay / a synthetic event), the doc must not be edited since its last known disk hash (`!is_dirty()`). | `w52_split_emission_does_not_pair_doc_edited_since_deletion` (`poll.rs` `w52_tests`): pre-fix `left: ".../proj/b.rs" right: ".../proj/a.rs"` → stays `a.rs` `DeletedOnDisk`, text kept. Guards green pre- and post-fix: `w52_split_emission_removed_then_created_pairs_clean_doc` (the brief's injection), `w52_same_batch_removed_created_keeps_pairing_for_dirty_doc` (in-window pairing unchanged) |
| P1 | **Late pairing by content at reconcile (the real `w18_m2` shape)**: when a `Created`/`Modified` observation finds the doc's path gone (`poll.rs:562-575`) and the doc is clean, `find_late_pair` (`poll.rs:56`) scans the parent of the deepest missing ancestor (file form: siblings; folder form: sibling dirs × suffix), requires content hash equality + `identity_allows` (W20-L4 veto) + exactly one match, then runs the in-window tail: `mark_deleted_on_disk` → `repath_doc` (`settle_deleted_after_repath` clears the flag, `Clean`) → `persist_session_locked`. | `w52_rename_before_watch_registration_reconciled_by_content` (120 dirs × 10 files + `a.rs`; rename, replay `Modified(a.rs)`): pre-fix `left: ".../proj/a.rs" right: ".../proj/b.rs"` → `b.rs`, `Clean`, save at the new path ok. `w52_folder_rename_before_watch_registration_reconciled_by_content`: pre-fix `left: ".../proj/sub/x.rs" right: ".../proj/sub_r/x.rs"` → re-pathed. Guards green pre- and post-fix: `w52_late_pairing_refuses_doc_edited_since_last_disk_hash` (dirty → `a.rs` `DeletedOnDisk`), `w52_late_pairing_refuses_recreated_identical_sibling` (delete+create, new inode → vetoed) |
| P2 | `w18_m2_external_rename_at_index_ready_repaths_regression` kept unchanged as the integration guard; the injected twins above are the primary regressions (deterministic: injected under the state lock, no real-watcher timing). | green 3/3 full `app` binary runs under 16 hogs (below) |
| X1 (found, beyond the listed rows) | `crates/scode-workspace/src/watch.rs:1110,1183`: a debounced event carrying notify's `Rescan` flag (inotify queue overflow, `max_queued_events` 16384 on this box; a 12k-file scan emits ~24k `OPEN`/`CLOSE_NOWRITE` events on our recursive watch) was dropped by `translate` (`EventKind::Other → {}`), contradicting the module contract "queue overflow also yields `RescanNeeded` — never a silent miss". `convert` now sets `pending_rescan`. | `w52_queue_overflow_demand_surfaces_as_rescan_needed` (`watch.rs:2205`): pre-fix `left: None right: Some(RescanNeeded)` → `RescanNeeded` on the next poll. Not observed under load in this session (0 `Other` events in 13 traced runs); fixed by reading. Separate commit — revertable alone. |

Red run (pre-fix tree, `red-real-prefix-run.txt`): `test result: FAILED. 4 passed; 3 failed` — the three P1 tests above. The brief's own
injection (`red-prefix-run.txt`): `1 passed; 1 failed` as reported. Mutation checks on the final tree: `find_late_pair` disabled →
exactly the two reconcile tests fail (`mutant-A.txt`: 5 passed / 2 failed); `late_pair_allowed` removed from the file-form filter →
exactly the dirty-late test fails (`mutant-B.txt`: 6 passed / 1 failed). After the red run the split/refusal tests were made
lock-atomic (the fixture's own installer thread raced them under the parallel lib-test run: first workspace run 857/2, own test;
same event sequence, same assertions).

## Budget, method, fallback (P1 reconcile search)

Cost is O(entries of one directory): one `stat` per entry, a read+hash only for identity-compatible entries; bounded by
`LATE_PAIR_MAX_DIR_ENTRIES = 1000`. Measured (debug build, `w52_rename_before_watch_registration_reconciled_by_content`,
121-entry parent = the `w18_m2` root shape, 5 runs): 0.96 / 1.00 / 1.05 / 1.12 / 1.28 ms, once per missing clean doc at reconcile.
Fallback: > 1000 entries, a non-unique match, a cross-parent move, or a dirty doc → no pairing, today's `DeletedOnDisk` stands.
Filesystem without dev/ino/birth → hash-only heuristic (the documented W20-L4 trade-off).

## Verification (final tree `42e8b40` + this diff)

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | exit 0 (re-run after the last edit) |
| `cargo clippy --workspace --all-targets -- -D warnings` | exit 0, 0 warnings (re-run after the last edit) |
| `cargo test -p scode-workspace -p scode-app --all-targets` | **289 passed / 0 failed / 2 ignored** (app 172, workspace 117) |
| same `-- --ignored` | 2 passed / 0 failed (app real rust-analyzer 4.27 s, w32 100k list 5.42 s) |
| TLC, `specs/tla/run.sh`, `TLA2TOOLS_JAR=/home/thragg/nsh/scode/specs/tla/tla2tools.jar` (tla2tools 2.19, Java 21) | 5/5 green: DocSync 363/114, ExtRpc 848/227, LspSync 13701/2461, SaveWatch 6564/1202, SearchCancel 126/28 (`tlc.txt`) |
| Operation-model fuzz (harness `$HOME/cache/w52-fuzz`, repointed, release, seed 20261215) | canonical trials 0–16: **17 trials / 578 ops / 0 violations / 166.2 s**; extended trials 17–24: **8 trials / 272 ops / 0 violations / 79.8 s**; per-op counts identical to W51 (`edit2=60` / `21`) |
| `cargo test --workspace --no-fail-fast` | **859 passed / 0 failed / 6 ignored** = HEAD 851 (W51 at `8b78a59`; `74c2f42` and `42e8b40` add/remove 0 `#[test]`) + 8 new. Exit 0, final code |
| `app` test binary × 3 under 16 CPU hogs (loadavg 0.95 → 9.57) | 62/0 · 62/0 · 62/0; `w18_m2` ok ×3, `w24_m1_offer_cleared_on_external_rename` ok ×3 (pre-fix: that twin FAILED in 2 of 13 traced whole-binary runs at 16–40 hogs) |
| lib `w52_*` × 7 parallel reruns | 7/7 each |

First workspace attempt on this tree: 857 passed / 2 failed — own racy test (fixed, see above) and the documented
`w31b_x3_spawned_thread_names_visible_in_comm` load flake (`scode-index`, `fff watch coalescer missing` in `/proc` list; unchanged here).

## Files changed

| File | Change |
|---|---|
| `crates/scode-app/src/poll.rs` | `deleted_batch` stamping (`:19`); `late_pair_allowed`; `find_late_pair` + `late_pair_matches` + bound; reconcile late pair in the vanished branch; batch ids in `poll_events`; `w26_tests` call sites; `w52_tests` (`:1404-1658`, 7 tests) |
| `crates/scode-app/src/state.rs`, `lib.rs` | `DocEntry.deleted_batch`, `ProjectState.pending_fs_batch`, `AppState.fs_batch_seq` |
| `crates/scode-app/src/project.rs` | installer drain assigns a batch id per drained emission; replay passes `None` |
| `crates/scode-app/src/intel.rs` | detached-RO synthetic event carries a batch id |
| `crates/scode-workspace/src/watch.rs` | overflow → `pending_rescan` (X1) + unit test |

No `docs/` edits; `SaveWatch.tla`, `DocFileState` and the coalescer untouched; 0 comments added or removed (code-comments skill; the
existing W-referenced comments in the touched files are left as found, none became false).

## For the owner

1. `research/briefs/W52-fix-pairing.md` P1 "finding" (split `Removed`/`Created` emissions past a pairing window) does not reproduce;
   the pre-fix `Created` pairing has no window. The defect is the spawn-to-watch gap (`open_project` → inotify registration lags the
   index publish under load). Fixing it at the source would mean registering the root watch before publishing the index, which W15
   M6 measured at ~400 ms at 100k (first-rows budget) — hence the reconcile-side fix here.
2. Residual after this fix: a rename that lands in the gap and moves the file to a *different parent* is not found (one-level
   sibling scan); the doc stays `DeletedOnDisk` as before. A rename of a dirty doc in the gap is deliberately not paired (brief rule).
3. Behavior change to be aware of: a dirty doc is no longer content-paired across watcher batches (split emission); same-batch
   pairing and every `Renamed(a→b)` path are unchanged. Not reachable by the fuzz under normal load (split needs ≥ 75 ms between
   `MOVED_FROM` and `MOVED_TO`); 0 violations in 25 trials.
4. W52-X1 is outside the listed rows; it is a one-line contract fix with its own red test and a separate commit.
5. `w18_m2` is now green under 16-hog load, but it remains a real-watcher timing test; the deterministic twins are the primary guard.
