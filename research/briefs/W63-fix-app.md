# W30 — fix brief `w63-fix-app`: implement the measured opportunities of ``research/notes/w62-review-app.md` (+ `research/probes/w62-review-app/`), `research/notes/w61-fix-app.md`, `docs/adr/0013-shared-editor-document.md`` in ``crates/scode-app/**`, `crates/scode-workspace/src/watch.rs` (W62-03/W62-04 only)`

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w62-review-app.md` (+ `research/probes/w62-review-app/`), `research/notes/w61-fix-app.md`, `docs/adr/0013-shared-editor-document.md`` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | finding (`research/notes/w62-review-app.md`) | fix | must keep / red-first |
|---|---|---|---|
| W62-01 MEDIUM | `is_backup_destination` returns at the **first** differing component: an outer move to a non-backup name plus an inner backup-shaped ancestor (`d/sub/f.txt` → `e/sub~/f.txt`) is allowed to follow (`poll.rs:105-120`) | decide on **every** differing component: a backup-shaped component anywhere between the common ancestor and the file means never-follow; red-first with the reviewer's multi-component probes (clean and dirty) | the W59 decision holds per component |
| W62-02 MEDIUM | a backup hold is not remembered: after `d→d~` holds a doc DeletedOnDisk at `d/f.txt`, a later `Renamed(d~→e)` or `Renamed(d~/f.txt→other/f.txt)` re-pairs the clean doc onto the backup content (`poll.rs:622-645`, `:756-875`) | remember the hold per document (a set of held backup destinations, cleared only by an explicit user action: reopen/reload/resolve or the source reappearing); a destination under a held backup path is never eligible for pairing in any arm; red-first with the reviewer's held-then-renamed probes | SaveWatch exactly-once |
| W62-03 MEDIUM | the single-file fallback retargets to any existing same-parent file named in raw events without identity evidence: rename A→B + delete B + create `sibling.txt` hijacks the watch to the sibling (`watch.rs:1194-1219`) | the fallback requires evidence (content hash or length+mtime match against the doc's last-known disk identity); with no evidence emit `RescanNeeded`/leave `only` unchanged — never guess; red-first with the reviewer's hijack probe | detached RO watch contract |
| W62-04 LOW | on rename A→B + old-name recreate A, `content_seen` scans `seen` including the original A → spurious synthetic `Modified(B)` (`watch.rs:1183-1193`) | scan only events after the rename for the new name; red-first per the probe | no spurious events |