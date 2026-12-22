# W30 — fix brief `w65-fix-app`: implement the measured opportunities of ``research/notes/w64-review-app.md` (+ `research/probes/w64-review-app/`), `research/notes/w63-fix-app.md`, `docs/adr/0013-shared-editor-document.md`` in ``crates/scode-app/**`, `crates/scode-workspace/src/watch.rs` (W64-03/W64-04 only)`

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w64-review-app.md` (+ `research/probes/w64-review-app/`), `research/notes/w63-fix-app.md`, `docs/adr/0013-shared-editor-document.md`` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | finding (`research/notes/w64-review-app.md`) | fix | must keep / red-first |
|---|---|---|---|
| **Design directive** | the pairing logic is heuristic over collapsed inotify events; every audit finds a deeper composition | **identity over heuristics**: a document moves to a new path only on content-hash (+ file identity where available) evidence tied to that document's last known disk content; names decide only the *negative* (never follow backup-shaped names); when evidence is absent or ambiguous the doc goes `DeletedOnDisk` and a `RescanNeeded` is emitted — never a guess | SaveWatch exactly-once; the W59 decision |
| W64-01 MEDIUM | `is_backup_destination` aligns parent components by depth after the common prefix; an outer move that inserts a component hides an inner backup-shaped component (`d/sub/f.txt` → `e/inner/sub~/f.txt`) (`poll.rs:109-137`) | decide on the destination's components **as a set relative to the last known path** (any backup-shaped component of the destination below the common ancestor that is not present in the source → never follow), independent of depth; red-first with the reviewer's probe (clean + dirty) | W59 decision per component |
| W64-02 MEDIUM | held-backup memory records a fixed path and checks containment/equality; after the held backup tree/file is moved to a non-backup-shaped path, the stale hold blocks nothing and a clean held doc re-paths onto the backup bytes (`poll.rs:160-165`, `:229-233`, `:847-854`, `:923-925`) | key the hold by **content identity** (hash + length of the backup bytes at hold time) in addition to path: any candidate whose content identity matches a held backup is never eligible, wherever it lives; red-first with the held-then-moved probes | holds cleared only by explicit user action / source reappearance |
| W64-03 MEDIUM | rename A→B + atomic replace B + old-name recreate A in one debounce collapses into "B overwrite + Created(A)"; both fallback guards fail; the watcher stays on A and misses B (`watch.rs:1202-1242`) | when the watched path exists again but its content identity differs from the last-known and a same-parent candidate matches the identity, retarget to the candidate; otherwise emit `RescanNeeded` (never silently stay on a recreated unrelated A); red-first per the probe | single-file watch contract |
| W64-04 MEDIUM | the fallback accepts any unique existing same-parent file named by both `Removed` and `Created/Modified` raw events — no relation/identity required; an unrelated C removed+recreated in the window hijacks the watch (`watch.rs:1207-1239`) | require content-identity match (hash/length) against the doc's last-known disk content for any fallback retarget; without it → `RescanNeeded`; red-first with the hijack probe | never guess |