# W30 — fix brief `w61-fix-app`: implement the measured opportunities of ``research/notes/w60-review-app.md` (+ `research/probes/w60-review-app/`), `research/notes/w59-fix-app.md`, `docs/adr/0013-shared-editor-document.md`` in ``crates/scode-app/**`, `crates/scode-workspace/src/watch.rs` (W60-02 only)`

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w60-review-app.md` (+ `research/probes/w60-review-app/`), `research/notes/w59-fix-app.md`, `docs/adr/0013-shared-editor-document.md`` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | finding (`research/notes/w60-review-app.md`) | fix | must keep / red-first |
|---|---|---|---|
| W60-01 MEDIUM | directory backup-shaped renames bypass `pair_destination` (only immediate basenames compared): `d` → `d~` with per-file events for `d~/a.txt` moves the doc under the backup (`poll.rs:616-619`, `:799-803`, `:852-854`) | apply the predicate to **every path component** of the destination relative to the source (a backup-shaped component anywhere under a renamed directory means "never follow"), in the exact `Renamed` arm, the unpaired file/dir arms and `find_late_pair`; red-first with the reviewer's directory probes (per-file events after the dir event, and the cross-batch form) | SaveWatch exactly-once; the W59 decision holds per component |
| W60-02 MEDIUM | same-batch single-file `rename A->B` followed by an atomic replace of B (`write tmp; rename tmp->B`) yields an empty batch, `only` stays at A, no event; a detached RO doc stays at A with stale text (`watch.rs:1163-1194`) | make the retarget resolve from the batch's full event set (including events that the `only` filter would drop): compute the new name from any `Renamed(A->X)` in `raw` before filtering, retarget, then filter; never produce an empty batch when a retarget happened; red-first with the reviewer's chain probe | single-file watch contract; W58-03 semantics |