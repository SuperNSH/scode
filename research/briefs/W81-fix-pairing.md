# W81 — close W80-02 and W80-03 (low): in-IDE folder rename and the willRenameFiles window

| | |
|---|---|
| Status | active |
| Owner | w81-fix agent (orchestrator t5g) |
| Last updated | 2026-12-19 |
| Depends on | `research/notes/w80-review-app.md` (+ `research/probes/w80-review-app/`), `research/notes/w79b-fix.md`, `crates/scode-app/src/project.rs` (`rename_file`), `crates/scode-app/src/poll.rs` |

## Rows
| row | finding | fix | red-first |
|---|---|---|---|
| R-01 | W80-02 in-IDE folder rename resets prompts of deleted siblings | `rename_file`'s re-path loop uses `repath_doc_state` semantics: a document that is already deleted keeps its prompt (answered stays answered); only present documents get `move_prompt = None` | the reviewer's `w80…rename_file-folder…` probe |
| R-02 | W80-03 document opened at the rename target inside the `willRenameFiles` window | After the server round trip and **before** the move, re-check the target under the lock: if an open document now lives at the target path (or under the target folder for a folder rename), abort the rename (`Err(Conflict)` naming the document; nothing moved; no `didRenameFiles`); the same check runs again right before the re-path loop | `w80c-…opened-at-the-rename-target…` (mock server with a slow `willRename`) |

## Guard set
All probe groups (main, w58, w60, w62, w64, w66, w71–w80) green; `cargo test --workspace` at the HEAD total
(1 061) + new, 0 failed, twice; `--ignored`; clippy; fmt; TLC 5/5; fuzz canonical + extended + trials 30–43 + 20,
0 violations.

## Rules
- Worktree `../scode-wt-w81-fix` on `opt/w81-fix` from `feat/root-core` HEAD; `export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w81-fix-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH`; wait for >= 3 GiB free before cargo; `CARGO_BUILD_JOBS=3`; never `/tmp`.
- No `docs/` or `specs/` edits. No subagents. `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, no panics on public input; zero comments except lint-required docs and single `why:` lines.

## Deliverable
`research/notes/w81-fix.md`. Commit on `opt/w81-fix`; then exactly: `hc send t5g 'w81-fix: DONE <n_rows>/<n_reverted> <headline>'`.
