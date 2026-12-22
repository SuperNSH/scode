# W71 — external-rename handling becomes explicit-only (closes W66-01..08 by construction)

| | |
|---|---|
| Status | active |
| Owner | w71-pairing agent (orchestrator t5g) |
| Last updated | 2026-12-19 |
| Depends on | `research/notes/w66-review-app.md` (6 medium + 2 low), `research/notes/w65-fix-app.md`, `research/notes/w63-fix-app.md`, `research/notes/OWNER-DECISIONS.md` (W59/W61/W63 decisions), `crates/scode-app/src/poll.rs`, `crates/scode-workspace/src/watch.rs`, `specs/tla/SaveWatch.tla`, `research/probes/w66-review-app/` (probes + logs) |

## Owner decision for this wave (replaces the heuristic pairing design)
A document follows a rename **only** on an explicit `Renamed(from = document path, to)` event. Everything else
that looks like a move is surfaced, never guessed:

1. **Explicit `Renamed` with `from` = the document's path** → follow to `to`, unless `to` (or any component of
   it) is backup-shaped — the existing negative rule stays (never follow `f.txt → f.txt~`, `#f#`, `a~`, `.orig`,
   numbered/timestamped, per component). A backup-shaped destination leaves the document `DeletedOnDisk` as
   today, so the vim/emacs save flows (`4913 → f.txt`, `f.txt → f.txt~`) keep working through the replace path.
2. **Unexplained removal** (`Removed` with no explicit `Renamed` whose `from` is the document path, including
   the watcher's collapsed batches and cross-directory moves) → `DeletedOnDisk` **+ `RescanNeeded`** (never a
   silent stay) **+ one `MoveCandidates { doc, candidates }` event** from a bounded scan (§P-2). The UI prompts
   "File moved to …? [Follow] [Keep] [Save As]". Following is an explicit call.
3. **Removed**: content-identity pairing of `Removed`+`Created`, `find_late_pair`, the held-backup memory, the
   single-file hash fallback, the content-stamped old-name-recreate retarget. There is nothing left to attack.

## Rows
| row | change | red-first / must keep |
|---|---|---|
| **P-1** | `crates/scode-app/src/poll.rs`: delete Removed+Created content-identity pairing, `find_late_pair`, `held_backups` (and its maintenance in `project.rs`/`state.rs`), the unpaired/late-pair arms. Keep: explicit `Renamed(from = doc path, to)` → follow with the backup-shaped negative rule (set-relative predicate on `to` stays as the *only* name rule); `Renamed(_, to = doc path)` → replace/reload/conflict path unchanged (vim/emacs atomic saves). Unexplained removal → `DeletedOnDisk` + `RescanNeeded` | red-first: every W66 probe that asserted mis-pairing now asserts `DeletedOnDisk` + `RescanNeeded` and that the doc did **not** change path; quote each before/after. The W58/W60/W62/W64 probe suites: list every expectation that asserted automatic pairing of Removed+Created and change it to the new contract with one-line rationale each |
| **P-2** | `MoveCandidates { doc: DocId, candidates: Vec<MoveCandidate { path, is_dir_parent_same: bool }> }` event, emitted once per unexplained removal after a **bounded** scan: under the project root, depth ≤ 4, ≤ 2 000 entries or 50 ms (whichever first), content identity = hash + length of the document's last known disk bytes (no pairing, only listing). Zero or one candidate still emits (empty list = plain deletion). `App::follow_move(doc, to) -> ScodeResult<()>`: re-paths the document (requires `to` to be a listed candidate **or** inside the trusted root and not backup-shaped; refuses when the doc is read-only/outside root), clears `DeletedOnDisk`, retargets the single-file watcher; `App::dismiss_move_candidates(doc)` | tests: candidate list exact on a 3-candidate fixture; bounded scan budget (entries/time) asserted; `follow_move` on a non-candidate outside root refused; `follow_move` onto a backup-shaped path refused; dirty doc keeps its text and becomes `ChangedOnDisk`-conflict at the new path |
| **P-3** | `App::reconcile_moves() -> ScodeResult<usize>`: re-runs the bounded candidate scan for every `DeletedOnDisk` document (deduplicated per removal), re-emitting `MoveCandidates` when the list changed; never follows. The UI calls it on `RescanNeeded` and on focus. No polling thread | test: file appears after deletion → `reconcile_moves` finds it, count = 1; unchanged → no event |
| **P-4** | `crates/scode-workspace/src/watch.rs` single-file watcher: retarget **only** on explicit `Renamed(from = watched, to)` (the watcher pairs MOVED_FROM/MOVED_TO inside its batch); everything else emits `RescanNeeded`; delete the content-stamp retarget and the missing-only fallback; add `Watcher::retarget(from, to)` for `follow_move` | red-first with the W66 watch probes (`watch-chain-rename-atomic-recreate-follows-final`, `watch-old-name-recreate-same-content-not-silent`, `watch-missing-only-sibling-delete-create-diff-content-rescans`, …) under the new contract: explicit rename → follows; recreate/replace chains → `RescanNeeded` with the watcher still on the old path until `retarget` |
| **P-5** | `SaveWatch.tla` + the operation-model fuzz (`research/probes/w64-review-app/fuzz.sh` or its current home): model explicit-rename-only (no automatic following of unexplained removals; `RescanNeeded` emitted for every unexplained removal; exactly-once save semantics unchanged). Re-export the invariants in `specs/tla/MUTATION.md` terms **as owner amendment text in the note** (no `specs/` edits) | TLC 5/5 with `TLA2TOOLS_JAR=/home/thragg/nsh/scode/specs/tla/tla2tools.jar ./specs/tla/run.sh`; fuzz canonical + extended ≥ 120 s, 0 violations |
| **P-6** | UI contract lines (append to `research/notes/w71-pairing.md`, and a short "External renames" section in `research/probes/w29-uiready/contract/LIFECYCLE-ERRORS.md`): the `MoveCandidates` DTO, `follow_move`/`dismiss_move_candidates`/`reconcile_moves` signatures, the recommended prompt copy, and the W66-08 trade-off (a genuinely new file with the same bytes as a removed file is a *candidate*, never auto-followed) | — |

## Verification
All reviewer probe suites (W58, W60, W62, W64, W66) green under the new contract; `cargo test --workspace`
at the HEAD total (991) + new with 0 failed (list removed tests with rationale); `--ignored` real
rust-analyzer; clippy; fmt; TLC 5/5; fuzz ≥ 120 s.

## Rules
- Worktree `../scode-wt-w71-pairing` on `opt/w71-pairing` from `feat/root-core` HEAD.
- `export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w71-pairing-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH` in every shell; wait for >= 3 GiB free before cargo; `CARGO_BUILD_JOBS=3`; never two cargo builds at once; never `/tmp`.
- No `docs/` or `specs/` edits (owner amendments as text in the note). No subagents. `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, no panics on public input, `ScodeResult<T>`. Existing public signatures other than the removed pairing paths keep their shape (UI contract).

## Deliverable
`research/notes/w71-pairing.md`: red-first quotes, the table of changed expectations, the removed-code
inventory (symbols + line counts), owner amendment text (ADR-0002 / PRD 090 §rename / MUTATION.md). Commit on
`opt/w71-pairing`; then exactly:
`hc send t5g 'w71-pairing: DONE <n_rows>/<n_reverted> <lines removed> lines of pairing heuristics removed; <headline>'`.
