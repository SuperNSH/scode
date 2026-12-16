# W30 — fix brief `w59-fix-app`: implement the measured opportunities of ``research/notes/w58-review-app.md` (+ `research/probes/w58-review-app/`), `research/notes/w57-fix-app.md`, `docs/adr/0013-shared-editor-document.md`` in ``crates/scode-app/**`, `crates/scode-workspace/src/watch.rs` (W58-03 only)`

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w58-review-app.md` (+ `research/probes/w58-review-app/`), `research/notes/w57-fix-app.md`, `docs/adr/0013-shared-editor-document.md`` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | finding (`research/notes/w58-review-app.md`) | fix | must keep / red-first |
|---|---|---|---|
| W58-01 HIGH (first) | the backup-destination guard lives only in the exact `Renamed(old->backup)` arm (`poll.rs:599-633`); the unpaired `Removed(old)+Created(backup)` shape (`:705-709`), the split-batch shape and the reconcile-side late pairing (`:729-850`) still move a doc onto the backup | **one predicate, every arm**: factor `is_backup_destination(old, new)` + the content/identity evidence into a single decision used by `Renamed`, unpaired same-batch, cross-batch and `find_late_pair`; a backup-shaped destination never receives the document in any shape — the doc goes `DeletedOnDisk` at the old path (or reloads when the source reappears, as W57 already does for the Renamed arm); red-first: the reviewer's seam probes for all four shapes (dirty and clean docs) | SaveWatch exactly-once; W52 pairing rules; vim/emacs acceptance |
| W58-02 MEDIUM | a genuine external rename to a backup-shaped name with the source absent is swallowed (doc shows DeletedOnDisk) | **decision, not a code change**: never follow a backup-shaped name even when the source is absent — the DeletedOnDisk banner is the resolution path (the user can reopen/find the moved file); make it explicit: doc comment on the predicate, a test pinning the behaviour (both clean and dirty), and an owner line stating the trade-off (vim/emacs users vs a user who renames to `x.orig` on purpose); if the reviewer's probe expects pairing, adjust the probe expectation and say so in the note | documented trade-off |
| W58-03 MEDIUM | detached RO rename + write to the new name inside one debounce batch: `convert` filters with the old `only` before `set_only` retargets, so `Modified(new)` is dropped (`watch.rs:1157-1174`) | retarget atomically with the rename: apply the rename to the filter before the batch's later events are converted (or make `convert` consult the current filter per event); red-first with the reviewer's same-batch probe | single-file watch contract |
| W58-04 LOW | `save_as` still calls `pending_conflict(entry.doc.pending())` after its drain (`gaps.rs:387-389`) — the shared drain-instead-of-refuse fix was applied only to `save_locked` | apply W55-05's rule to `save_as` (snapshot before the guard, skip the headless refusal for shared docs, drain after the write); red-first per the probe | W53-01 one-snapshot rule |