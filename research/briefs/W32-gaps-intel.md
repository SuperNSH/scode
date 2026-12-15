# W32 — feature-gap brief `w32-gaps-intel`: close the UI-readiness gaps in ``crates/scode-app/**`, `crates/scode-lsp/**` (G17/G18 fields only), `crates/scode-search/**` (G19 stream consumption only)`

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
| G13 | F-75 settings into the core → `settings() -> Arc<Settings>` from `SettingsStore` (`settings.rs:257/303`), `update_settings(SettingsPatch)`, event `SettingsChanged`; consumed by `search_workspace` (`files.exclude`, `search.exclude`), LSP spawn (`lsp.enabled`), new-file defaults (EOL, tab size, `files.encoding`) | live apply without restart; invalid patch → `E_PARSE` with `detail`, nothing applied; `files.exclude`/`search.exclude` are glob lists applied on top of the ignore rules; settings are per-app (user level) in M1 | validation arm, search exclusion changes results, `lsp.enabled=false` → `capabilities` all false and no spawn, defaults on `new_file` |
| G14 | 060 §4 restart → `restart_lsp(project)` | pending → `StaleDropped`, client shut down (bounded), fresh client on the same recipes, `LspStatus` events through starting→ready; untrusted → `E_PERMISSION` | mock server: diagnostics flow again after restart, generation continuity (U6 rule), trust arm |
| G15 | 020 §3.4 "No language server" → `lsp_recipes(project) -> Vec<RecipeInfo{ language, display_name, available: bool }>` | which languages have recipes and whether the server binary/config is present; no spawn | shape, availability for rust (rust-analyzer absent headless → `available=false`), untrusted project still lists |
| G16 | F-41 language override → `set_language(project, doc, LangId)` | changes syntax highlighting + LSP routing for that doc; persisted in `TabState.language_override` (W32a G9); invalid id → `E_PARSE`; takes effect on the next highlight/request | highlight tokens change for a `.txt` file overridden to rust, persistence round-trip |
| G17 | F-47 prepare rename / preview (020 §4.6) → `prepare_rename(project, doc, utf16_offset) -> PendingRequest<PrepareRename{ range: Utf16Range, placeholder }>` and `rename_symbol(.., RenameOpts{ dry_run })` preview count via the existing `Completed` path | uses the server's `prepareProvider` when advertised, else the word at the cursor under the same validation; `dry_run` returns the count of editable occurrences without applying (`Completed::RenamePreview{ count }`); stale/rev rules as for rename | mock server with/without the capability, dry-run leaves the text untouched, stale drop |
| G18 | 060 §6 completion fidelity → `CompletionItemOut{ additional_text_edits: Vec<TextEdit>, is_incomplete: bool }` + `Completed::Completion{ is_incomplete }` | `additionalTextEdits` are UTF-16 edits the UI applies via `apply_edits` after inserting the primary edit; `is_incomplete` tells the UI to re-request on the next keystroke | mock server sends both fields; byte-identical other fields; the scode-lsp decode of the two optional fields |
| G19 | 090 §5 streaming search → `search_workspace_streamed(project, query) -> SearchHandle`, events `SearchRows{ handle, rows, done }` via `poll_events`, `cancel_search(handle)`; the batch API stays and is defined as the concatenation of the stream | ordering identical to the batch API (the rg differential is ordered), inflight ≤ cap, cancel stops rows, handle forgotten on `done`; bridge-owned tokens map onto the handle | differential vs batch on the 30k-query corpus (sampled), cancel, `SearchCancel.tla` semantics unchanged |
| G20 (optional) | F-45 / 110 §5 outside-root navigation → `open_document_read_only(path)` | read-only doc outside every root: no save (→ `E_PERMISSION`), no LSP, watcher watched individually; only if time permits — otherwise record as not shipped | permission arm, watcher on a single file |

## Setup
- Worktree `/home/thragg/nsh/scode-wt-w32-gaps-intel` on branch `opt/w32-gaps-intel` off `feat/root-core` (already created, clean).
  Every shell: `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export CARGO_TARGET_DIR=$HOME/cache/w32-gaps-intel-target; export TMPDIR=$HOME/cache/tmp; export CARGO_BUILD_JOBS=5`.
  `--release` for every number. Never `/tmp`. No subagents. No `unsafe`. Stable toolchain.
- Scope: ``crates/scode-app/**`, `crates/scode-lsp/**` (G17/G18 fields only), `crates/scode-search/**` (G19 stream consumption only)` plus `research/notes/w32-gaps-intel.md`. No `docs/`, `specs/`, root `Cargo.toml` pins (a new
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

## Report — `research/notes/w32-gaps-intel.md` (≤ 80 lines)
Header table; table (row → API added (file:line) → behaviour decided → tests (file:line) → red failure quoted →
latency class with the measurement); D1/lifecycle changes; fuzz numbers; workspace totals; **For the owner**
(decisions taken, PRD lines to amend); Not shipped.
Commits on `opt/w32-gaps-intel`: `feat(scode-app): …` (code + tests), `docs(notes): w32-gaps-intel`. `git status` clean at the end;
do not merge, push, or touch other worktrees. Finish with exactly
`hc send t5g 'w32-gaps-intel: DONE <n_shipped>/<n_not_shipped> <headline>'` — then stop.
