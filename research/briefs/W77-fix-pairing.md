# W77 — close W76-01..02 (medium) and W76-03..08 (low), without new regressions

| | |
|---|---|
| Status | active |
| Owner | w77-fix agent (orchestrator t5g) |
| Last updated | 2026-12-19 |
| Depends on | `research/notes/w76-review-app.md` (+ `research/probes/w76-review-app/`), `research/notes/w75-fix.md`, `crates/scode-app/src/{poll,save,shared,state}.rs`, `specs/tla/SaveWatch.tla` (amendment text) |

## Rows
| row | finding | fix | red-first |
|---|---|---|---|
| R-01 | W76-01 undrained shared keystroke at apply | Before choosing the clean/dirty branch in `observe_disk_bytes` (and in `external_write`), **drain pending shared-document edits under the lock** (the `shared.rs` drain) so `is_dirty()` reflects the keystroke; `Conflict(ChangedOnDisk)` and `file_state` must agree. If the drain is not possible at that point, treat the document as dirty (the safe branch: conflict, KeepMine required) | the reviewer's `w76a-a-shared-editor-keystroke-inside-the-window…` |
| R-02 | W76-02 regression: non-document rename no longer emits `FileChanged` | Restore: every explicit rename (and every other fs event) for a path that is not an open document emits `FileChanged { path }` as before the W75 merge (`apply_rename` returns early only after announcing; `settle_renames` announces the final `to` of every rename it settles); regression test for the real watcher | `w76…rename-naming-no-open-document…` (real watcher) |
| R-03 | W76-03 `reconcile_moves` between chunks | A batch in progress is **atomic for planning**: `reconcile_moves` (and `surface_missing_docs`) skip documents that the current `FsBatch` already carried (track `carried` in the batch state until the batch completes); test with a 257-event batch and a reconcile/close landing between chunks | the two `w76b-a-…-between-the-two-chunks…` probes |
| R-04 | W76-04 double offer | Dedupe `scan_set` by `DocHandle` (one scan, one offer per document per batch) | `w76b-a-deleted-document-that-is-both-touched-and-reoffered…` |
| R-05 | W76-05 bare `.jb_old/` directory | Hold a destination whose **any component** is exactly `.jb_old` / `.jb_tmp` / `___jb_old___` / `___jb_tmp___` (directory or file); mark the premise in the note (JetBrains documented behaviour, URL if reachable, else "assumed") | `w76e-a-safe-write-through-a-bare-jb_old-directory…` |
| R-06 | W76-06 Emacs backup-directory file as candidate | A candidate whose component ends with `!{source}~` or `!{source}.~N~` (Emacs `backup-directory-alist` maps `/`→`!`) is never offered; also exclude any backup-shaped component in candidate paths generally | `w76f-an-emacs-backup-directory-file-is-not-a-move-candidate` |
| R-07 | W76-07 comment audit | Delete the 13 `pub(crate)` comment lines (fix the check regex to `pub(\(\w+\))?`); re-run `comments-check` → 0 | script output |
| R-08 | W76-08 KeepMine revoked by re-observation | `deleted_on_disk` is idempotent for an already-deleted dirty document: a duplicate `Removed`, a folder rename that carries it, `RescanNeeded`, and `surface_missing` must keep `consented`/prompt state; `DeletedOnDisk` is raised once per deletion. Add the `~deleted` guard to the `Deleted` step of the `SaveWatch` amendment text; the fuzz's extra trial range 30–43 must be 0 violations (it found 5) | `w76…keepmine…` probes + fuzz trials 30–43 |

## Guard set (all must be green on the fix tree; no earlier expectation may change without a one-line rationale)
main, w58, w60, w62, w64, w66, w71, w72, w73, w74, w75, w76 probe groups; W53/W48 closures; `cargo test
--workspace` at the HEAD total (1 027) + new, 0 failed; `--ignored`; clippy; fmt; TLC 5/5; fuzz canonical +
extended ≥ 120 s **plus trials 30–43**, 0 violations.

## Rules
- Worktree `../scode-wt-w77-fix` on `opt/w77-fix` from `feat/root-core` HEAD.
- `export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w77-fix-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH` in every shell; wait for >= 3 GiB free before cargo; `CARGO_BUILD_JOBS=3`; never two cargo builds at once; never `/tmp`; red proofs in a **separate** target dir (W75 hit a cargo fingerprint hazard).
- No `docs/` or `specs/` edits. No subagents. `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, no panics on public input; zero comments except lint-required docs and single `why:` lines.

## Deliverable
`research/notes/w77-fix.md` (red quotes per row). Commit on `opt/w77-fix`; then exactly:
`hc send t5g 'w77-fix: DONE <n_rows>/<n_reverted> <headline>'`.
