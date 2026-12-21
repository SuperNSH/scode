# W87 — close W86-01..05 in one wave, two parallel work packages (testing after merge)

| | |
|---|---|
| Status | active |
| Owner | w87-poll + w87-project agents (orchestrator t5g) |
| Last updated | 2026-12-20 |
| Depends on | `research/notes/w86-review-app.md` (+ `research/probes/w86-review-app/`), `research/notes/w85-fix.md` |

## Package A — `w87-poll` (owns `crates/scode-app/src/poll.rs` + its test modules + the `w86*`/`w87*` probes)
| row | finding | fix |
|---|---|---|
| A-1 | W86-01 continuation captures a later carry | `rename_candidates` second loop continues a re-pathed document only by a rename whose source covers its **pre-batch** path or the path an **earlier-evaluated** rename carried it onto — never a path a later rename carried it onto; `settle_renames` must not re-evaluate a rename that selected nothing at a later pass against documents moved after it (a rename selects at most once per document per batch). |
| A-2 | W86-02 real watcher names a moved file by its pre-swap path / temp name / bare `Created` | A rename whose `from` no longer exists but names the **pre-swap** path of a document the batch already carried is matched by **content identity + same-batch cookie/chronology** to that document (the one explicit case where the kernel history is authoritative: a swap followed by a move out of the swapped folder); a bare `Created(h.txt)` after a swap with a missing `g.txt` is a candidate, never a carry. Each document lands on its own file; the moved file's document follows, the other folder's document does not. |
| A-3 | W86-05 contest set split across two emissions | A blocked, unpaired rename (half of a swap/rotation) is kept across emissions for one more debounce window (store the pending half at batch end exactly as the poll-chunk boundary already does, and complete it when its other half arrives); it never applies alone. |

## Package B — `w87-project` (owns `crates/scode-app/src/project.rs`, `intel.rs`, `gaps.rs` + their tests)
| row | finding | fix |
|---|---|---|
| B-1 | W86-03 detached document opened in the LSP | Skip `is_detached()` documents in `attach_clients_to_live_trusted` and `restart_lsp` (as `lsp_forward_delta`, the diagnostics loop and `lsp_for` already do). |
| B-2 | W86-04 empty path in refusals | `close_document`'s Prompt/SaveAll refusals name `reported_path()`; `reopen_with_encoding`, `restore_backup`, `discard_backup` refuse a detached document with `E_CONFLICT` naming the former path (gate on `is_detached()` before reading a path). |

## Per-agent verification (minimal — the full suite runs once after both merge)
- Red-first: your rows' reviewer probes (`research/probes/w86-review-app/`) red at the base, green on the fix tree; transplanted unit tests red at base / green on fix.
- `cargo check -p scode-app`, `cargo test -p scode-app <your new tests>`, the `w86` probe group, clippy + fmt on the crate. **Do not** run the workspace suite, fuzz, TLC or the full guard set.
- Zero comments except lint-required docs and single `why:` lines; `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, no panics on public input; no `docs/` or `specs/` edits; no subagents.
- Own worktree and own target dir; parallel cargo builds are allowed **in this wave only** with `CARGO_BUILD_JOBS=2`; still wait for ≥ 2.5 GiB free; never `/tmp`.

## Deliverable
`research/notes/w87-<package>.md` (red quotes per row). Commit on `opt/w87-<package>`; then exactly:
`hc send t5g 'w87-<package>: DONE <n_rows>/<n_reverted> <headline>'`.
