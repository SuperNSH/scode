# W73 — close W72-01..08 (medium) and W72-09..18 (low): explicit-only renames, made airtight

| | |
|---|---|
| Status | active |
| Owner | w73-fix agent (orchestrator t5g) |
| Last updated | 2026-12-19 |
| Depends on | `research/notes/w72-review-app.md` (findings + probes), `research/notes/w71-pairing.md`, `crates/scode-app/src/poll.rs`, `crates/scode-workspace/src/watch.rs`, `research/probes/w71-pairing/tla/SaveWatchMoves.tla` (amendment text lives in the note) |

## Decisions (owner delegate; apply exactly)
A document's path changes **only** through (1) an explicit kernel rename pair whose `from` is the document's
current path and whose `to` is inside the root, not ignored and not backup-shaped, or (2) `follow_move`. Every
other shape is surfaced, never guessed. Every re-path re-observes the destination bytes exactly once per batch.

## Rows
| row | finding | fix | red-first / must keep |
|---|---|---|---|
| R-01 | W72-01 rename onto another open document | After re-pathing sources, **re-observe every document whose current path is a destination in the batch** (clean + bytes differ → reload + `ChangedOnDisk` reload notice; dirty + bytes differ → `ChangedOnDisk` conflict; equal → nothing). Never a stale Clean document over replaced bytes | the reviewer's probe `w72-rename-onto-open-document…` family; add the save-after case (save must write the buffer, not stale text, only after the conflict is resolved) |
| R-02 | W72-02 rename chains / swap through temp | Select affected documents by **pre-batch** path snapshot, apply the batch's renames in order, each document re-pathed **at most once per batch** to its final path; destinations re-observed once at batch end | `w72-swap-through-temp-keeps-each-document-on-its-own-file-{realfalse,realtrue}`, `…one-document-open…` |
| R-03 | W72-03 `Removed` while the file exists / swap observations | `Removed(p)` with `p` present at batch end → re-observe `p` (bytes differ → reload/conflict as R-01). Intermediate observations within one batch never surface (coalesce per document to the batch's final disk state) | swap-through-temp one-open-dirty: no spurious `ChangedOnDisk` |
| R-04 | W72-04 surviving heuristic `synthesize_unpaired_overwrite_renames` | Delete it. Pair `MOVED_FROM/MOVED_TO` **only by kernel rename cookie** (`notify` `Event.cookie`), falling back to same-batch single-candidate pairing only when cookies are absent (document when that is the case). `rm a b; recreate b` never yields `Renamed(a→b)` | seam `[Remove(a), From(c), Remove(b)]` and the recreate-after-150 ms probe |
| R-05 | W72-05 / W72-09 backup predicate | Hold when **any component** of the destination (relative to root, every depth) is backup-shaped; shapes: ends with `~` or `~~`, `.swp`/`.swo`/`.swoz`, `.bak`/`.orig`/`.bak~`, `.#name#` emacs locks, `name.swp`, numbered `name.123~`/timestamped, prefix `~`; **case-insensitive**; **Unicode-normalized** (NFC the component before matching, compare NFD/NFC). Vim `backupdir=.backup` (`mv f.txt .backup/f.txt~`) holds | every shape in the W72-09 list holds, clean and dirty; a destination named `~notes.md` (legit user file) is *not* held — document the trade-off |
| R-06 | W72-06 / W72-16 / W72-17 ignored / outside root | `repath_doc` and `follow_move` refuse destinations outside the root or under an ignored component (`E_PERMISSION`); such a rename surfaces the source as an unexplained removal (`DeletedOnDisk` + `RescanNeeded` + candidates). Watcher: a paired rename into an ignored/outside destination emits the **departure** (`Removed(from)`), never drops the event | `w72-rename-into-an-ignored-component…`, `…outside-the-root…`, `w72-follow-into-an-ignored-component…` |
| R-07 | W72-07 / W72-14 / W72-18 scan cost | (a) **one** candidate scan per batch for all missing documents (shared walk), (b) the scan runs **outside the state lock** (snapshot the per-doc identity list, release, scan, re-acquire to emit), (c) deadline checked **inside** hashing (chunk 1 MiB; hash head+tail 64 KiB first, full hash only on a head/tail match), (d) `reconcile_moves` rate-limited to one scan per debounce window and skipped when nothing changed since the last scan (tree revision counter from the watcher); still no polling thread | `poll_events(timeout=20ms)` on 20 removals over 2 000 entries: lock held ≤ 20 ms, total scan ≤ 100 ms; 6 × 64 MiB decoys ≤ 60 ms; focus storm 50 calls ≤ 1 scan |
| R-08 | W72-08 `retarget` ordering | Watch the new parent **first**; only then unwatch the old; on failure keep the old watch, `follow_move` returns `Err` and the document stays watched | `w72-retarget-failure-leaves-the-single-file-watch-intact` |
| R-09 | W72-10 pure move on a dirty document | `follow_move` with destination bytes equal to the document's base bytes: no conflict, KeepMine preserved (same as the explicit-rename path) | `w72-follow-pure-move-on-a-dirty-document…`, `…keeps-the-recorded-consent…` |
| R-10 | W72-11 / W72-13 prompt state | `dismiss_move_candidates` only while deleted (`Dismiss == /\ deleted`); a document whose file is present never carries a prompt; the **next** genuine removal offers again; an already-deleted document gets no first offer on a duplicate `Removed` | `w72-dismiss-while-present…`, `w72-held-backup-rename-stays-explained…` |
| R-11 | W72-12 reconcile heals a returned file | `reconcile_moves` re-observes `DeletedOnDisk` documents whose path exists again (reload/conflict as R-01), clears the prompt | `w72-reconcile-heals-a-deleted-document-whose-file-returned-without-an-event` |
| R-12 | W72-15 spec/code | (a) an explicit rename whose `from` is an already-`DeletedOnDisk` document is **not** that document's rename → not followed; surface as candidate (code now matches the spec); (b) `Follow`/explicit rename keeps `bufRev` when the destination bytes equal the base bytes, reloads only when clean **and** bytes differ — spec amendment text; (c)/(d) covered by R-10 | `w72-rename-of-an-already-deleted-document…`; TLC 5/5 + `SaveWatchMoves` amendment green, mutation catch rate ≥ 7/7 |

## Verification
All W72 probes green (list any whose *expectation* you changed with a one-line rationale); all earlier probe
suites (main, w58, w60, w62, w64, w66, w71) green; `cargo test --workspace` at the HEAD total (1 013) + new, 0
failed; `--ignored`; clippy; fmt; TLC 5/5 (`TLA2TOOLS_JAR=/home/thragg/nsh/scode/specs/tla/tla2tools.jar
./specs/tla/run.sh`); operation-model fuzz canonical + extended ≥ 120 s, 0 violations.

## Rules
- Worktree `../scode-wt-w73-fix` on `opt/w73-fix` from `feat/root-core` HEAD.
- `export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w73-fix-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH` in every shell; wait for >= 3 GiB free before cargo; `CARGO_BUILD_JOBS=3`; never two cargo builds at once; never `/tmp`.
- No `docs/` or `specs/` edits (amendments as text in the note). No subagents. `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, no panics on public input, `ScodeResult<T>`.

## Deliverable
`research/notes/w73-fix.md`: per row the red quote (pre-fix), the fix, the green run, numbers for R-07. Commit on
`opt/w73-fix`; then exactly: `hc send t5g 'w73-fix: DONE <n_rows>/<n_reverted> <headline>'`.
