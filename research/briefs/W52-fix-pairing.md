# W30 — fix brief `w52-fix-pairing`: implement the measured opportunities of ``crates/scode-app/tests/app.rs` test `w18_m2_external_rename_at_index_ready_repaths_regression` (fails under parallel load, passes isolated: `research/notes/w46-fix-app.md`, `research/notes/w51-fix-app.md`), the W25/W27 pairing notes (`research/notes/W25-fix-app.md`, `W27-fix-app.md`), `specs/tla/SaveWatch.tla`` in ``crates/scode-app/src/poll.rs` + `project.rs` (pairing/re-path logic only), `crates/scode-workspace/src/watch.rs` (coalescer pairing only) + their tests`

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``crates/scode-app/tests/app.rs` test `w18_m2_external_rename_at_index_ready_repaths_regression` (fails under parallel load, passes isolated: `research/notes/w46-fix-app.md`, `research/notes/w51-fix-app.md`), the W25/W27 pairing notes (`research/notes/W25-fix-app.md`, `W27-fix-app.md`), `specs/tla/SaveWatch.tla`` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | finding | fix | must keep / red-first |
|---|---|---|---|
| P1 | external rename seen as `Removed(a)` and `Created(b)` in **different debouncer emissions** more than the pairing window apart (parallel-load schedule; observed in every full workspace run since W43 as `w18_m2` "path stuck at a.rs, conflict DeletedOnDisk", passes isolated) | late pairing by content: while a doc is `DeletedOnDisk` and not edited since its last known disk hash, a later `Created`/`Renamed`-to event for a path whose content hash equals that hash re-paths the doc (same as an in-window pair) and clears the conflict; keep the in-window pairing exactly as today; red-first with a deterministic injection: `process_fs_event(Removed(a))`, advance the clock past the window, `process_fs_event(Created(b))` with identical bytes → today stays DeletedOnDisk, after: re-pathed + Clean; also the dirty-since case must NOT pair | SaveWatch exactly-once + coalescing (`specs/tla/SaveWatch.tla`, run TLC), the W25 duplicate-drop and W27 overwrite/split tests, the operation-model fuzz incl. extended trials (≥ 120 s), `w18_m2` itself green in 3 consecutive full workspace runs |
| P2 | `w18_m2` is a load-sensitive real-watcher test | keep it, but add the deterministic injected twin above as the primary regression (the real-watcher one stays as the integration guard) | |