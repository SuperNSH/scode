# Brief W13-app — `crates/scode-app`: the headless application core the UI binds to

Worktree: `/home/thragg/nsh/scode-wt-w13-app` (branch `opt/w13-app`, off `feat/root-core` ac3d103).
Scope: `crates/scode-app/**` (new) + the minimal enabling edits listed under "Allowed edits elsewhere" (+ report `research/notes/W13-app.md`).

## Goal (owner's words)
"When these sub-agents are done the end goal is to have 100% of the Rust core available, so we just bind the UI and everything is working: opening project, closing project, deleting project, LSP, new file, add file, delete file, search, every cursor-based capability, replacing find/search/replace." The eight core crates exist (`scode-proto`, `-doc`, `-syntax`, `-languages`, `-workspace`, `-index`, `-lsp`, `-search`; 542 workspace tests; see `research/notes/ROOT-CORE-SUMMARY.md`). **This crate is the binding surface**: every operation a UI needs, composed from the cores, typed, sync-friendly, tested end to end headlessly. After this crate, `ext/scode-native` (the nshm bridge, UI boundary, NOT in scope) should be a thin typed wrapper with no logic.

## Environment
- `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`; `export CARGO_TARGET_DIR=$HOME/cache/w13-app-target`; `export TMPDIR=$HOME/cache/tmp` (never `/tmp`); fixtures under `$HOME/cache/w13-app-fixtures`. `rust-analyzer` is installed for one `#[ignore]` real-server test.
- Skills: /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-fast-architecture/SKILL.md (single-writer actor for the app state; where the tokio runtime lives), /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-shared-work/SKILL.md (per-doc initialisation, cancellation, bounded results), /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-ownership-reuse/SKILL.md, /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-tdd-agents/SKILL.md, /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-guardrails/SKILL.md.

## Required reading (the contracts you compose; cite them in doc comments)
- `docs/prd/030-architecture.md` §2 (threads: one process; UI thread never blocks; async results tagged `(doc, rev)`; stale dropped), §4 (document model: Editor owns the buffer; `scode-doc` mirrors; `apply_local` for programmatic edits), §6 (command/event flow), §7 (errors).
- `docs/prd/040-editor-substrate.md` §5.1–§5.4 (echoing-controlled Editor; ref methods are Promises; `edit()` records then reconciles; request ids; UTF-16 positions), §9 (undo is the Editor's; reload recreates; save flow).
- `docs/prd/060-lsp.md` §4–§9 (lifecycle, sync, features, workspace edits, routing, failure policy), `docs/prd/090-workspace-io.md` §2–§11 (fs, watcher, index, search, save/conflicts, encoding, file ops, settings, session, trust), `docs/prd/050-syntax-intel.md` §4–§5 (highlighter/folds/brackets), `docs/prd/010-product-scope.md` §5 (F-xx rows), `docs/prd/100-performance.md` §2.
- Crate APIs: `crates/*/src/lib.rs` re-exports; `research/notes/W5-*.md`, `W8/W10/W12-fix-*.md` (API summaries and the "For the owner" sections: deviations already decided in code — debounce from last edit, lazy spawn, per-(doc,server) didOpen, drop-with-count ranges, coalescer semantics, encoding gates).

## Hard rules
- Crate-level `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`. NO dependency on nsh / nsh-core / nsh-base / tree-sitter directly (go through `scode-syntax`). No new external crates beyond the workspace pins (`tokio`, `parking_lot`, `serde`, `serde_json` dev). Public API returns `ScodeResult<T>`; no panic on public input; `AppEvent` and all result types are plain data (`Send`, no lifetimes into the app).
- **Editor ownership invariant**: the app never owns document text. The UI/Editor pushes `document_edited(doc, value)`; programmatic edits (`apply_edits`) are applied to the mirror via `ShadowDoc::apply_local` AND returned as `Vec<TextEdit>` (UTF-16) for the Editor to apply; the next `document_edited` echo reconciles. Undo is the Editor's; the app exposes `undo_boundary()` only as a no-op marker for the future bridge (document it).
- Staleness: every async result carries `(DocId, Revision)`; the app drops results older than the document's current revision (`AppEvent::StaleDropped`) — never surfaces them.
- Trust: untrusted project => no LSP spawn, no auto-save outside the workspace (reuse `scode_workspace::trust::Capabilities` and `scode_lsp::WorkspaceTrust`).
- Threads: one tokio multithread runtime (2 workers) owned by `App` for LSP; everything else synchronous behind a single `parking_lot::Mutex<AppState>`; watcher/index/LSP events are pulled by `poll_events(timeout)` and returned as `Vec<AppEvent>` (coalesced to one batch per call; never blocks longer than the timeout).

## Public API (design it; these are the shapes the bridge and the tests need)
```rust
pub struct App { /* runtime, state */ }
impl App {
    pub fn new(config: AppConfig) -> ScodeResult<Self>;             // storage root override for tests; registry with builtin packs; recipes
    // --- project ---
    pub fn open_project(&self, root: &Path, trust: TrustDecision) -> ScodeResult<ProjectHandle>; // trust check -> index open_best -> watcher -> LSP (lazy) -> session restore; emits IndexReady/SessionRestored
    pub fn close_project(&self, handle: ProjectHandle, dirty: DirtyPolicy) -> ScodeResult<CloseReport>; // DirtyPolicy::Prompt{..} returns the list; SaveAll; Discard; flush LSP, shutdown servers, stop watcher, persist session
    pub fn delete_project(&self, handle: ProjectHandle, confirm: bool) -> ScodeResult<()>; // close first; whole folder to trash (see allowed edits)
    pub fn trust(&self, root: &Path, trust_parent: bool) -> ScodeResult<()>; pub fn revoke_trust(&self, root: &Path) -> ScodeResult<()>;
    pub fn capabilities(&self, root: &Path) -> Capabilities;
    // --- files ---
    pub fn new_file(&self, p: ProjectHandle, path: &Path, content: &str) -> ScodeResult<DocHandle>; // create on disk (exclusive), index update via watcher, open document
    pub fn create_folder(&self, p: ProjectHandle, path: &Path) -> ScodeResult<()>;
    pub fn rename_file(&self, p: ProjectHandle, from: &Path, to: &Path) -> ScodeResult<RenameReport>; // validate, open docs re-pathed, LSP willRename/didRename when supported (else didOpen/didClose), closed-file text edits applied through workspace
    pub fn delete_file(&self, p: ProjectHandle, path: &Path) -> ScodeResult<()>; // close open doc (dirty -> policy), trash, LSP didClose/didDeleteFiles where supported
    // --- documents ---
    pub fn open_document(&self, p: ProjectHandle, path: &Path) -> ScodeResult<DocHandle>; // read+decode, ShadowDoc, LSP open (if trusted+language), index record_open, session tab
    pub fn close_document(&self, p: ProjectHandle, doc: DocHandle, dirty: DirtyPolicy) -> ScodeResult<()>;
    pub fn document_edited(&self, doc: DocHandle, value: &str) -> ScodeResult<Option<DocDelta>>; // Editor echo -> observe -> did_change
    pub fn apply_edits(&self, doc: DocHandle, edits: &[TextEdit], origin: EditOrigin) -> ScodeResult<Vec<TextEdit>>; // LSP/format/rename/replace -> apply_local -> edits for the Editor
    pub fn save_document(&self, doc: DocHandle) -> ScodeResult<SaveReport>; // 090 §6 flow: value==mirror check, backup, atomic write (encoding+EOL preserved), mark saved, LSP didSave, index
    pub fn save_all(&self, p: ProjectHandle) -> ScodeResult<SaveAllReport>;
    pub fn reload_document(&self, doc: DocHandle) -> ScodeResult<DocHandle>; // recreate ShadowDoc (never setValue); LSP resync; old DocHandle becomes invalid
    pub fn revert_document(&self, doc: DocHandle) -> ScodeResult<DocHandle>;
    pub fn document(&self, doc: DocHandle) -> ScodeResult<DocumentInfo>; // path, rev, dirty, language, encoding, eol, len, conflict view
    pub fn documents(&self, p: ProjectHandle) -> Vec<DocumentInfo>;
    pub fn document_text(&self, doc: DocHandle) -> ScodeResult<String>; // mirror text (for headless tests and save)
    // --- cursor-based capabilities (all take DocHandle + LineCol UTF-16) ---
    pub fn highlight(&self, doc: DocHandle, range: ByteRange, budget: Duration) -> ScodeResult<TokenBatch>;
    pub fn folds(&self, doc: DocHandle) -> ScodeResult<Vec<ByteRange>>;
    pub fn bracket_at(&self, doc: DocHandle, offset: u32) -> ScodeResult<Option<(ByteRange, ByteRange)>>;
    pub fn diagnostics(&self, doc: DocHandle) -> Vec<DiagnosticOut>;
    pub fn completion(&self, doc: DocHandle, pos: LineCol) -> ScodeResult<PendingRequest<Vec<CompletionOut>>>; // PendingRequest = pollable handle; `poll_events` delivers AppEvent::Completed{..}
    pub fn hover(&self, doc: DocHandle, pos: LineCol) -> ScodeResult<PendingRequest<Option<HoverOut>>>;
    pub fn definition(&self, doc: DocHandle, pos: LineCol) -> ScodeResult<PendingRequest<Vec<LocationOut>>>;
    pub fn references(&self, doc: DocHandle, pos: LineCol) -> ScodeResult<PendingRequest<Vec<LocationOut>>>;
    pub fn rename_symbol(&self, doc: DocHandle, pos: LineCol, new_name: &str) -> ScodeResult<PendingRequest<RenameReport>>; // plan; apply open docs via apply_edits, closed via workspace; atomic
    pub fn format_document(&self, doc: DocHandle) -> ScodeResult<PendingRequest<Vec<TextEdit>>>;
    pub fn code_actions(&self, doc: DocHandle, range: LineColRange) -> ScodeResult<PendingRequest<Vec<CodeActionOut>>>;
    pub fn apply_code_action(&self, doc: DocHandle, index: usize) -> ScodeResult<Vec<TextEdit>>;
    pub fn cancel(&self, req: RequestId) -> bool;
    // --- find / search / replace ---
    pub fn find_in_document(&self, doc: DocHandle, q: &FindQuery) -> ScodeResult<Vec<FindMatch>>; // regex/literal, case, whole word, UTF-16 ranges, sorted; cap 10k
    pub fn replace_in_document(&self, doc: DocHandle, q: &FindQuery, replacement: &str, scope: ReplaceScope) -> ScodeResult<Vec<TextEdit>>; // One{from} | All -> apply_edits(EditOrigin::Replace)
    pub fn search_workspace(&self, p: ProjectHandle, q: &TextQuery, cancel: CancelToken) -> ScodeResult<SearchReport + Vec<FileMatch>>; // uses the index when ready; partial flag surfaced
    pub fn structural_search(&self, p: ProjectHandle, q: &StructuralQuery, cancel: CancelToken) -> ScodeResult<...>;
    pub fn quick_open(&self, p: ProjectHandle, query: &str, limit: usize) -> ScodeResult<Vec<PathMatch>>;
    pub fn palette(&self, commands: &[&str], query: &str, limit: usize) -> Vec<(usize, f32)>;
    // --- events ---
    pub fn poll_events(&self, timeout: Duration) -> Vec<AppEvent>; // FileChanged/FileDeleted -> Conflict{doc, view} or silent reload for clean docs; DiagnosticsUpdated; IndexReady; LspStatus; Completed{req}; StaleDropped; SessionRestored; RescanNeeded
}
```
Keep the signatures close; adjust types to what the crates actually export (e.g. reuse `scode_lsp::features::{CompletionOut,...}` names as they are).

## Allowed edits elsewhere (minimal, each justified in the report)
1. `crates/scode-workspace`: add `ops::delete_folder(fs, path)` (recursive move to trash; refuse project roots unless `confirm`) if the existing API cannot delete a directory; nothing else.
2. `crates/scode-lsp`: expose the mock server as `pub mod mock_server` behind a cargo feature `mock-server` (so `scode-app` dev-deps can spawn it) — move `tests/common/mod.rs` there, keep scode-lsp's own tests using it. Add `did_rename_files`/`will_rename_files` wrappers only if the PRD §7 ops are missing; do not change the transport.
3. Root `Cargo.toml`: add `"crates/scode-app"` to `members` and `scode-app = { path = ... }` to `[workspace.dependencies]`. Nothing else.
Anything else you need: STOP and report it (the orchestrator will decide).

## Tests (all headless; tempdir workspace under `$TMPDIR`; mock LSP server; real watcher; at least these)
1. **D1 headless script** (one test, in order, assertions after every step): open project (2 rust files + 1 json) -> `quick_open("lib")` finds the file -> open document -> `document_edited` typing -> diagnostics arrive (mock publishes on didChange) -> `find_in_document` -> `replace_in_document` all -> `save_document` -> close -> reopen: bytes preserved, encoding/EOL preserved -> `rename_symbol` (mock returns a WorkspaceEdit touching both open and closed files; both applied atomically; open doc echo reconciles) -> `search_workspace("fn main")` finds both -> `delete_file` -> LSP got didClose/didDeleteFiles -> `close_project` -> reopen project: session restored with the same open tabs.
2. **Project lifecycle**: untrusted project -> zero LSP spawns (mock never started), capabilities all false; `delete_project` moves the folder to trash (files gone from the original path, present under trash); `close_project` with dirty docs under each `DirtyPolicy`.
3. **Files**: new_file exclusive (existing -> E_CONFLICT), create_folder, rename_file updates open docs + LSP, delete_file with a dirty open doc under each policy.
4. **Conflicts (real watcher)**: external modify of a clean doc -> silent reload event; of a dirty doc -> `Conflict` event with `ConflictView::ChangedOnDisk`; external delete -> `DeletedOnDisk`; save after `KeepMine` overwrites with consent recorded; kill -9 during save (fault-injecting fs) leaves the original intact and a backup is offered.
5. **Cursor capabilities**: completion/hover/definition/references/format/code actions round-trip against the mock with UTF-16 positions on a CJK file; stale completion (edit after request) dropped with `StaleDropped`; cancel; `highlight`/`folds`/`bracket_at` on a Rust doc; unknown language -> plain text (no highlight, LSP none).
6. **Find/replace**: regex + literal, case, whole word, UTF-16 ranges on CJK/emoji; `replace` One/All; `$1` group refs.
7. **Session**: restore after drop+new App (same storage root); corrupt session -> clean + `SessionRestored{recovered:false}`.
8. `#[ignore]` real `rust-analyzer`: open project on a tiny fixture crate -> first diagnostics <= 3 s -> `definition` works.
9. Workspace `cargo test --workspace --no-fail-fast` green (542 + yours); clippy/fmt/doc clean.

## Budgets (Divan `benches/app_bench.rs`, generated fixtures; method per PRD 100 §3)
| bench | budget |
|---|---|
| `open_project_100k_to_first_rows` (open + `poll_events` until IndexReady-partial; 100k-file tree cached under `$HOME/cache`) | <= 100 ms to first rows; full ready <= 2 s |
| `open_document_10mb` | <= 150 ms |
| `edit_echo_overhead_1mb` (document_edited on a 1 MiB doc, incl. did_change enqueue) | <= 2 ms |
| `save_document_1mb` | <= 20 ms ack |
| `quick_open_100k` p95 | <= 50 ms |
| `find_in_document_1mb_regex` | <= 20 ms |
| `facade_roundtrip_completion` (mock reply, excluding server time) | <= 5 ms |
Written fallback for any miss.

## Deliver
1. Report `research/notes/W13-app.md` (<= 90 lines): public API summary (the full list), the "binding table" (UI need -> app method -> test that proves it, one row per checklist item: open/close/delete project, trust, new/add/rename/delete file, open/close/edit/save/reload document, every cursor capability, find/search/replace, workspace/structural search, quick open, palette, events, session), dependency direction (`cargo tree -p scode-app -e normal --depth 1` + no nsh/tree-sitter), test counts, bench table, honest misses with fallbacks, owner notes.
2. Commit on `opt/w13-app` (DO NOT push): `git add Cargo.toml Cargo.lock crates research/notes/W13-app.md && git commit -m "feat(scode-app): headless application core — every UI-bindable operation composed from the cores"`.
3. `hc send t5g 'w13-app: DONE <one line: methods, tests, D1 script result, key budgets>'` (or `w13-app: BLOCKED <reason>`).
Do NOT start subagents.
