# W32 — feature-gap brief `w32-gaps-files`: close the UI-readiness gaps in ``crates/scode-app/**`, `crates/scode-proto/**` (new DTO fields only)`

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/w29-uiready.md` (+ appendices `research/probes/w29-uiready/contract/*.md`), `research/notes/w29-bind.md` §3, `research/notes/w31-fix-app.md`, `AGENTS.md`, `docs/project-structure.md`, `docs/prd/020-ux-spec.md`, `docs/prd/080-ui-nsh.md`, `docs/prd/090-workspace-io.md`, `docs/prd/110-security.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
The W29 UI-readiness audit mapped 57 PRD feature/flow lines to `scode-app`: 30 exposed, 4 partial, 11 missing.
Every row below is a PRD line the UI needs and the core does not expose yet. You add them the way the rest of
the crate was built: the app stays headless and logic-complete, the bridge stays a typed wrapper.

## Rows
| row | PRD line → API to add | behaviour (decide minimal, VS Code-like) | tests |
|---|---|---|---|
| G1 | 020 §4.1 explorer listing → `list_dir(project, path, ListOpts{ show_hidden, use_ignore_rules }) -> Vec<DirEntry{ path, name, is_dir, len, modified_ms? }>` | one level, dirs first then name-sorted; ignore rules from the workspace `IgnoreSet`; served from the index when it is complete for that subtree, else `read_dir`; a missing dir → `E_NOT_FOUND`, outside root → `E_PERMISSION`; the explorer refreshes on `FileChanged`/`IndexReady` as today | hidden/ignored filtering, dirs-first order, symlinked dir (loop-safe: do not follow), non-UTF-8 names, root listing of a 100k fixture ≤ 20 ms |
| G2 | F-26/F-29/F-40 (byte-based APIs vs UTF-16 TSX) → `utf16_to_byte(doc, off)`, `byte_to_utf16(doc, off)`, `byte_to_line_col(doc, off)`, `line_col_to_utf16(doc, lc)` on `App` | through `ShadowDoc` (`shadow.rs:114-120`); offsets at end-of-text allowed, beyond → `E_PARSE` with `detail`; line/col beyond the line → `E_PARSE`; dirty docs convert against the mirror (pending echo → `E_CONFLICT` like the other echo-dependent calls) | round-trips incl. CJK/emoji/CR-LF, boundaries, the error arms, sync class on 10k lines |
| G3 | 020 §4.7 save-as → `save_as(project, doc, path)` | writes the doc text to `path` with the doc's encoding/EOL (encoding check as in `save_document`), then re-paths the open doc to the new path (same text, revision continues, dirty cleared), the old file stays untouched; watcher/LSP see a new file; session updated; `path` outside root → `E_PERMISSION`; existing target → overwritten only with `overwrite: true` in the args, else `E_CONFLICT` | disk content, handle re-pathed (`document(doc).path`), old file intact, conflict arm, session, D1 unaffected |
| G4 | F-73 reopen with encoding → `reopen_with_encoding(project, doc, Encoding)` | clean doc only (dirty → `E_CONFLICT`, nothing changes): re-decode from disk with the chosen encoding, same handle, new revision, `DocumentReloaded` event, encoding recorded for later saves; undecodable → `E_ENCODING` and the doc untouched | latin1/utf-16 fixtures from the W12 corpus, dirty refusal, event |
| G5 | F-74 EOL toggle → `set_eol(project, doc, Eol) -> Vec<TextEdit>` | returns UTF-16 `TextEdit`s that rewrite line endings for the Editor to apply (Editor-ownership invariant), sets the save EOL; if the current text has no line ending of the other kind, returns an empty list and still sets the EOL; no-op when already that EOL | CRLF↔LF both directions, mixed endings, the Editor-applied text equals the expected normalization (use `document_edited` in the test) |
| G6 | Compare (P1) → `disk_text(project, doc) -> String` | current on-disk text decoded with the doc's encoding; missing file → `E_NOT_FOUND`; async by nature | deleted-on-disk arm, encoding |
| G7 | recovery sheet → `restore_backup(project, doc)` / `discard_backup(project, doc)` | restore: backup replaces the file on disk (clean doc → reload event; dirty doc → `E_CONFLICT`), then the backup is deleted; discard: deletes the backup only; both → `BackupOffered` state cleared | `BackupManager::restore_backup` (`backup.rs:308`) behaviour kept; dirty refusal; events |
| G8 | F-34 binary guard → `DocumentInfo.binary: bool` + `open_document` refuses a binary file with `E_UNSUPPORTED` unless `OpenOpts{ allow_binary }` (new `open_document_with`) | binary = NUL byte in the first 8 KiB (same heuristic as search); `document_text` on an allowed binary doc is the lossy text; session restore of such a tab reopens with `allow_binary` | NUL at byte 0 / 8191 / 8192, UTF-16 files with NULs must NOT count as binary (BOM check first), refusal leaves no handle |
| G9 | F-01/F-77 session cursor/scroll/layout → `set_tab_state(project, doc, TabState{ cursor: Option<LineCol>, anchor: Option<LineCol>, scroll_top: Option<f32>, language_override: Option<LangId>, preview: bool })`, `tab_state(doc)`, `set_window_layout(project, layout_json: String)`, `window_layout(project)`; `SessionRestored.tabs` and `documents()` carry them | persisted through the (debounced) session writer; restored on open; cursor applies to the Editor on mount (the UI's job; the core stores/returns it); layout is an opaque ≤ 64 KiB string validated only for size | round-trip through a new `App`, size cap → `E_PARSE`, debounce interaction |
| G10 | F-79 recent workspaces → `recent_projects() -> Vec<RecentProject{ root, last_opened_ms? }>` | recorded on every `open_project`, capped at 20, newest first, stored in the session store; a root that no longer exists is still listed (UI decides) | cap, order, persistence |
| G11 | trust sheet (gap L) → `trust_state(root) -> TrustState{ Undecided, Trusted{ parent }, Untrusted }` | from the trust store; never fails open | three states |
| G12 | 030 §7 quit → `shutdown(self, timeout) -> ShutdownReport{ servers_stopped, killed, elapsed_ms }` | explicit: stops servers within `timeout` (kill fallback after), flushes the session synchronously, then drops; `Drop` keeps today's behaviour as the fallback | with a mock server: ≤ 100 ms with no servers; bounded with a stuck server |

## Setup
- Worktree `/home/thragg/nsh/scode-wt-w32-gaps-files` on branch `opt/w32-gaps-files` off `feat/root-core` (already created, clean).
  Every shell: `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export CARGO_TARGET_DIR=$HOME/cache/w32-gaps-files-target; export TMPDIR=$HOME/cache/tmp; export CARGO_BUILD_JOBS=5`.
  `--release` for every number. Never `/tmp`. No subagents. No `unsafe`. Stable toolchain.
- Scope: ``crates/scode-app/**`, `crates/scode-proto/**` (new DTO fields only)` plus `research/notes/w32-gaps-files.md`. No `docs/`, `specs/`, root `Cargo.toml` pins (a new
  dependency needs the orchestrator: propose it in the report; prefer std and already-pinned deps).
- Rules that stay: `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, `ScodeResult<T>` on public fns, no
  panics on public input, no nsh/tree-sitter types in non-owner crates, the Editor-ownership invariant (the
  app mirrors and hands edits back; any text change the UI must apply is returned as UTF-16 `TextEdit`s the
  way `apply_edits` does), staleness by `(DocHandle, Revision)`, trust checked live at every LSP use site,
  every new public DTO crossable per `research/notes/w29-bind.md` §3 (no `PathBuf`/`Duration`/tuple
  structs/newtypes in new DTO fields without the documented bridge mapping; newtypes that already cross are fine).
- Design rule: where the PRD line is ambiguous, choose the VS Code-like behaviour, keep it minimal, and record
  the decision under "For the owner" — do not invent features without a PRD line.

## Method, per row
1. **Red first**: write the acceptance test(s) for the row before the code — they fail to compile or fail
   their assertion on the pre-fix tree; quote the failure in the report. Cover the error arm too (the
   error contract in `w29-uiready.md` §5: which code, retryable, nothing mutated on refusal).
2. Implement; update the D1 script (`crates/scode-app/tests/app.rs`) only if a row changes the first-connection
   sequence; add the new calls to the lifecycle/session tests where they interact with session persistence.
3. **Measure** every new sync-candidate API on a 10k-line doc / 100k-file project (`--release`, p50/min, load
   noted) and classify it sync-safe (< 1 ms) or async in the report; anything that does I/O is async by nature.
4. **Re-verify**: `cargo test -p <crates> --all-targets` (plus `--ignored` real-server tests), the app
   operation-model fuzz used in W25–W27 (≥ 120 s) when the watcher/session/echo paths changed,
   `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`, then
   `cargo test --workspace --no-fail-fast` (expect the HEAD total plus your new tests; 0 failed).
5. A row you cannot complete with proof is **not shipped**: revert it and record it under "Not shipped, why".

## Report — `research/notes/w32-gaps-files.md` (≤ 80 lines)
Header table; table (row → API added (file:line) → behaviour decided → tests (file:line) → red failure quoted →
latency class with the measurement); D1/lifecycle changes; fuzz numbers; workspace totals; **For the owner**
(decisions taken, PRD lines to amend); Not shipped.
Commits on `opt/w32-gaps-files`: `feat(scode-app): …` (code + tests), `docs(notes): w32-gaps-files`. `git status` clean at the end;
do not merge, push, or touch other worktrees. Finish with exactly
`hc send t5g 'w32-gaps-files: DONE <n_shipped>/<n_not_shipped> <headline>'` — then stop.
