# W75 — close W74-01 (medium) and W74-02..08 (low)

| | |
|---|---|
| Status | active |
| Owner | w75-fix agent (orchestrator t5g) |
| Last updated | 2026-12-19 |
| Depends on | `research/notes/w74-review-app.md` (+ `research/probes/w74-review-app/`), `research/notes/w73-fix.md`, `crates/scode-app/src/poll.rs`, `crates/scode-workspace/src/watch.rs` |

## Rows
| row | finding | fix | red-first |
|---|---|---|---|
| R-01 | W74-01 unlocked apply undoes a save | The apply of the unlocked observation is **conditional**: per document compare `(path, buffer_rev, disk_hash)` with the snapshot taken before the lock was dropped; on any mismatch discard the stale read and re-observe that document under the lock (cheap: one metadata + hash). Same for `reconcile_moves`. Invariant: a save that completed inside the window is never reverted — the buffer keeps the saved text, `disk_hash` is the saved one, no `DocumentReloaded` with stale bytes | the reviewer's `w74-…save-inside-window…` probes + a new test with a seam that forces the save between snapshot and apply |
| R-02 | W74-02 256-event chunk boundary | The **whole watcher batch** is one `FsBatch` (snapshot + `repathed` set span all chunks; process in chunks for the lock-holding parts only) — a swap straddling chunk 256 keeps each document on its file | `w74b-swap-renames-straddling-the-256-event-poll-chunk…lead-255` |
| R-03 | W74-03 cookieless single-candidate fallback | Remove the fallback: no cookie ⇒ no pairing; the halves surface as `Removed`/`Created` (unexplained removal → candidates). Update the doc text that described the fallback | `w74a-cookieless-single-candidate-fallback-never-joins…`; the real inotify swap probe stays green |
| R-04 | W74-04 JetBrains safe write | Add `___jb_old___` / `___jb_tmp___` (and `.jb_old`/`.jb_tmp` prefixes JetBrains uses for directories) to the backup-shaped set, any depth; document follows the **replacement** at its own path (`f.txt` rewritten) through the replace path | `w74c-jetbrains-safe-write-keeps-the-document-on-the-real-file-real-{false,true}` |
| R-05 | W74-05 folder-then-file chains | Apply a batch's explicit renames **iteratively to a fixpoint** (re-resolve each `from` against current paths after earlier renames; bounded by the number of renames), so `d→e` then `e/f.txt→x.txt` lands the document on `x.txt` | `w74b-folder-then-file-rename-in-one-batch…` |
| R-06 | W74-06 spec text | Amendment text: the equal-bytes branch sets `conflict = FALSE` (code behaviour, R-09); TLC on the amended copy green, mutations ≥ 7/7 | TLC run |
| R-07 | W74-07 debug scaffolding | Delete the five `W73_DEBUG_WATCH` `eprintln!` guards | `grep -c W73_DEBUG_WATCH crates/scode-app/src/poll.rs` → 0 |
| R-08 | W74-08 comments | Delete the 245 non-required comment lines (keep the 43 `missing_docs`-required `///` on `pub` items; rewrite at most a handful of outside facts as single `why:` lines) | the reviewer's `comments-w73-diff.txt` list → 0 remaining |

## Verification
All W74 probes green; all earlier probe suites (main, w58, w60, w62, w64, w66, w71, w72, w73) green;
`cargo test --workspace` at the HEAD total (1 016) + new, 0 failed; `--ignored`; clippy; fmt; TLC 5/5; fuzz ≥ 120 s,
0 violations.

## Rules
- Worktree `../scode-wt-w75-fix` on `opt/w75-fix` from `feat/root-core` HEAD.
- `export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w75-fix-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH` in every shell; wait for >= 3 GiB free before cargo; `CARGO_BUILD_JOBS=3`; never two cargo builds at once; never `/tmp`.
- No `docs/` or `specs/` edits. No subagents. `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, no panics on public input.

## Deliverable
`research/notes/w75-fix.md` (red quotes per row). Commit on `opt/w75-fix`; then exactly:
`hc send t5g 'w75-fix: DONE <n_rows>/<n_reverted> <headline>'`.
