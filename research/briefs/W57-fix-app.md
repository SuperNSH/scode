# W30 — fix brief `w57-fix-app`: implement the measured opportunities of ``research/notes/w55-review-app.md` (+ `research/probes/w55-review-app/`), `research/notes/w52-fix-pairing.md`, `research/notes/w54-fix-app.md`, `docs/adr/0013-shared-editor-document.md`` in ``crates/scode-app/**`, `crates/scode-workspace/src/watch.rs` (W55-03/W55-04 only)`

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w55-review-app.md` (+ `research/probes/w55-review-app/`), `research/notes/w52-fix-pairing.md`, `research/notes/w54-fix-app.md`, `docs/adr/0013-shared-editor-document.md`` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | finding (`research/notes/w55-review-app.md`) | fix | must keep / red-first |
|---|---|---|---|
| W55-01 HIGH (first) | an external editor saving by renaming the original to a **backup** and writing a new file under the original name (Emacs `backup-by-copying:nil`, Vim `backupcopy=auto`) arrives as `Renamed(a -> backup)` + `Created(a)`; `poll.rs:484-503` re-paths the open doc onto the backup unconditionally (since W14), later writes land on the backup | a `Renamed` whose destination looks like a backup of the source (same dir, name derived: `a~`, `.a.swp`, `#a#`, `a.orig`, `a.bak`, timestamped variants — define the predicate and document it) **and** whose source path exists again with the doc's content/identity within the same or a following batch must not move the doc: keep it on the original name and treat the rewritten file as an external change (reload if clean / conflict if dirty); decide with content identity, not names alone where possible; red-first with the reviewer's seam probes (4 variants incl. the real-watcher one) | SaveWatch exactly-once; the W52 pairing rules (dirty-since refused, identity veto) unchanged; the vim/emacs sequence is the acceptance case |
| W55-02 MEDIUM | every `SaveAll` consumer saves once and closes without re-checking; a shared doc still dirty after a keystroke-during-write (`mark_saved_current` refused the stale rev) is closed anyway (`project.rs:1075-1078`, `:1667-1670`, `:1738-1740`, `:1830-1858`) | after the save pass, re-check dirty state per doc: a still-dirty doc is **not** closed — the close report names it and the policy arms (`SaveAll` → retry once, then refuse with `E_CONFLICT` naming the doc; `Discard` unchanged); red-first with the reviewer's scripted-keystroke-during-write probe | no data loss on close/delete_project |
| W55-03 MEDIUM | W54-introduced: a detached RO file renamed within its directory is re-pathed but the single-file watch still filters on the old name → every later change missed (`watch.rs:1167-1171`, `:1125-1134`, `poll.rs:484-506`) | re-arm (or retarget) the watch on re-path: the `only` filter follows the doc's current path; expose a setter on the watcher handle; red-first per the reviewer's probe (rename, then modify → new text observed) | detached RO watcher contract |
| W55-04 LOW | a detached RO document under a default-ignored path component (`target/`, `node_modules/`, …) is never watched (`watch.rs:225-238`, `:1159-1165`; `intel.rs:811`) | a single-file watch must bypass the default ignore filter (pass an explicit empty ignore set / an `ignore_nothing` flag) — an explicitly opened file is never ignored; red-first per the probe | explicit-open semantics |
| W55-05 LOW | a keystroke between the drain and the `pending()` guard refuses a shared save with the headless remedy text (`project.rs:430-436`) | for shared documents, drain again and save the latest snapshot instead of refusing (the source is authoritative); keep the refusal for headless; red-first per the probe | W53-01 one-snapshot rule |