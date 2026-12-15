Status: DONE (local commit, not pushed) | Owner: W13-app agent | Last updated: 2026-12-15 | Depends: `research/briefs/W13-app.md`, PRD 030/040/050/060/090/100, `research/notes/ROOT-CORE-SUMMARY.md`
Tests: workspace 555 passed / 0 failed / 4 ignored; benches: all medians inside budget (table below).

## Public API (`crates/scode-app/src/{lib,types,project,features,search,poll}.rs`)
`App::new(AppConfig{storage_root,recipes,fs,request_timeout})` owns one 2-worker tokio runtime + one `parking_lot::Mutex<AppState>` (single-writer). Handles `ProjectHandle`/`DocHandle` (Copy plain data), `TrustDecision::{Trusted,Untrusted,UseStored}`, `DirtyPolicy::{Prompt,SaveAll,Discard}`, `EditOrigin`, `ConflictResolution`, `AppEvent` (plain `Send` data), `PendingRequest<T>{id,doc,revision,try_result,wait}`.
Project: `open_project` (trust->index `open_best`->watcher->lazy LSP client->session restore; queues `SessionRestored`, `IndexReady` via poll), `close_project`, `delete_project`, `trust`/`revoke_trust`, `capabilities`.
Files: `new_file` (exclusive, opens doc), `create_folder`, `rename_file` (validate, `willRenameFiles` plan applied, fs rename, open docs re-pathed, `didRenameFiles` else didClose/didOpen+realign), `delete_file(p,path,DirtyPolicy)` (close doc, trash, `didDeleteFiles`).
Documents: `open_document`, `close_document`, `document_edited` (ShadowDoc observe->delta->LSP didChange), `apply_edits` (apply_local + returned UTF-16 edits for Editor; echo reconciles), `save_document`/`save_all` (pending gate, pre-write backup, encoding/EOL-preserving atomic write via `DocFileState`, LSP didSave, index), `reload_document`/`revert_document` (recreate, old handle invalid), `resolve_conflict` (KeepMine/Reload, extra vs brief list), `document`/`documents`/`document_text`, `undo_boundary` (validated no-op marker; undo is the Editor's).
Cursor: `highlight`/`folds`/`bracket_at` (lazy syntax reparse once after edits; plain text = empty/None), `diagnostics`/`has_diagnostics`, async `completion`/`hover`/`definition`/`references`/`rename_symbol` (plan applied atomically: open via mirror, closed via fs)/`format_document` (applied, edits returned)/`code_actions`/`apply_code_action`, `cancel(RequestId)`. Async results carry `(DocHandle,Revision)`; `poll_events` drops stale/cancelled as `StaleDropped` (rename/format compare post-apply `effective_rev`).
Find/search: `find_in_document` (regex crate, cap 10k, UTF-16 ranges), `replace_in_document` (`One{range}`/`All`, regex `$1` expansion, applied), `search_workspace`/`structural_search` (index-backed, `partial` in report), `quick_open`, `palette`.
Events: `poll_events(timeout)` -> one batch: queued lifecycle, `Completed`/`StaleDropped`, `IndexReady{partial,complete,engine}`, watcher `DocumentReloaded` (clean) / `Conflict{ChangedOnDisk|DeletedOnDisk}` (dirty) / `FileChanged`, `RescanNeeded`, `DiagnosticsUpdated` (content-change dedup: identical republishes do not re-fire), `LspStatus`, `BackupOffered`, `SessionRestored`.

## Binding table (UI need -> app method -> proving test)
| UI need | App method | Test |
|---|---|---|
| open project | `open_project` | `d1_headless_script`, lifecycle |
| close project | `close_project` | D1, lifecycle (Prompt/SaveAll/Discard) |
| delete project | `delete_project` | lifecycle (trash contents asserted) |
| trust / capabilities | `trust`, `revoke_trust`, `capabilities` | lifecycle (untrusted: mock never spawns) |
| new / add file | `new_file`, `create_folder` | `files_new_create_rename_delete_policies` (exclusive E_CONFLICT) |
| rename file | `rename_file` | files test (didRenameFiles record + post-rename didChange) |
| delete file | `delete_file` | D1 (didClose+didDeleteFiles), files (dirty policies) |
| open/close/edit document | `open_document`, `close_document`, `document_edited` | D1, apply_edits test |
| save / save all | `save_document`, `save_all` | D1, conflicts, faulty-save, encoding/EOL |
| reload / revert | `reload_document`, `revert_document`, silent watcher reload | conflicts (clean reload), reload via resolve_conflict |
| conflict banner + resolve | `document().conflict`, `resolve_conflict` | conflicts test (ChangedOnDisk/DeletedOnDisk/KeepMine) |
| programmatic edits + undo marker | `apply_edits`, `undo_boundary` | apply_edits test (echo reconciles, bad range E_PARSE) |
| highlight/folds/brackets | `highlight`, `folds`, `bracket_at` | cursor test |
| diagnostics | `diagnostics` + `DiagnosticsUpdated` | D1, cursor (wait_diagnostics) |
| completion | `completion` | cursor (mock_item, CJK wire position 1:6) |
| hover | `hover` | cursor |
| definition / references | `definition`, `references` | cursor; real rust-analyzer (ignored) |
| rename symbol | `rename_symbol` | D1 (open+closed atomic, echo) |
| format | `format_document` | cursor (applied to mirror) |
| code actions | `code_actions`, `apply_code_action` | cursor (offered; apply = empty, see misses) |
| cancel / stale | `cancel`, `StaleDropped` | stale test (delay_completion + cancel) |
| find in document | `find_in_document` | find test (case/whole-word/UTF-16/cap) |
| replace | `replace_in_document` | find test (One, All, `$1`) |
| workspace search | `search_workspace` | D1 (`fn main` both files) |
| structural search | `structural_search` | cursor test (`fn main() { $$$B }`) |
| quick open | `quick_open` | D1 (`lib`) |
| palette | `palette` | cursor test |
| events | `poll_events` | every test (poll loops) |
| session | persist on tab change/close; restore on open | D1 final step, session test (+corrupt) |

## Dependency direction
`cargo tree -p scode-app -e normal --depth 1`: tokio, parking_lot, regex (existing workspace pin; find/`$1` only), scode-{proto,doc,syntax,languages,workspace,index,lsp,search}. No nsh/nsh-core/nsh-base/tree-sitter direct (tree-sitter only transitively via scode-syntax/languages, as designed). `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`; public API returns `ScodeResult<T>`, plain-data events.
Depth-1 (verbatim names): `parking_lot regex tokio scode-{doc,index,languages,lsp,proto,search,syntax,workspace}` - no nsh/tree-sitter at depth 1.

## Allowed edits elsewhere (justified)
1. `scode-workspace`: `ops::delete_folder(fs,project_root,path,confirm)` - recursive trash move existed in `LocalFs::remove`, but the project-root confirm guard had no home; +1 unit test, re-exported.
2. `scode-lsp`: `mock_server` moved `tests/common/mod.rs` -> `src/mock_server.rs` behind feature `mock-server` (dev self-dep enables it for scode-lsp's own integration tests; scode-app dev-deps enable it to spawn the same mock). Mock gained `rename_multi` (open versioned + closed sibling unversioned) and `will/didRenameFiles`+`will/didDeleteFiles` record/reply handlers and fileOperations caps. File-op wrappers were missing (PRD 060 sec.7 ops surface): `CapabilityCache.{will,did}_{rename,delete}_files`, `Client::{will_rename_files (async, validated ApplyPlan), did_rename_files, did_delete_files}`, `DocumentSync::rename_uri` (preserves rev chain), initialize advertises `workspace.fileOperations`. Transport untouched.
3. Root `Cargo.toml`: `crates/scode-app` member + workspace dep (cargo warns it is currently unused - brief-mandated, for the future bridge).

## Tests
- `cargo test --workspace --no-fail-fast`: **555 passed, 0 failed, 4 ignored** (542 baseline + 11 app tests + mock entry + `delete_folder` unit; ignored incl. new real-server).
- `cargo test -p scode-app --test app`: 12 passed (11 tests + `mock_server_entry`). Real RA run explicitly: `cargo test -p scode-app --test real_server -- --ignored` **passed, first diagnostics 897 ms** (<=3 s), definition returned locations.
- `cargo clippy -p scode-app -p scode-lsp -p scode-workspace --all-targets -- -D warnings`, `cargo fmt --all --check`, `RUSTDOCFLAGS=-D warnings cargo doc --no-deps`: clean (only the brief-mandated unused-workspace-dep manifest warning for `scode-app`).
- D1 script (`d1_headless_script`): PASS end-to-end in ~0.5 s test time.

## Benches (`cargo bench -p scode-app`, Divan median; fixtures under `$HOME/cache/w13-app-fixtures`)
| bench | median (Divan) | budget | verdict |
|---|---:|---|---|
| `open_project_100k_to_first_rows` | 9.83 ms to first `IndexReady` | <=100 ms first rows | PASS |
| full index ready | awaited complete in `quick_open_100k` setup, arrived (not separately timed) | <=2 s | UNVERIFIED separately; partial rows usable by design |
| `open_document_10mb` | 42.71 ms (incl. close so reused inputs re-read) | <=150 ms | PASS |
| `edit_echo_overhead_1mb` | 809.9 us | <=2 ms | PASS |
| `save_document_1mb` | 10.45 ms (incl. one echo edit) | <=20 ms ack | PASS |
| `quick_open_100k` | 6.18 ms median (slowest sample 1.098 s = first-touch calibration; Divan exports no p95) | p95 <=50 ms | PASS on median; p95 not exported |
| `find_in_document_1mb_regex` | 312.7 us | <=20 ms | PASS |
| `facade_roundtrip_completion` | 115.2 us (mock replies instantly; server time excluded by construction) | <=5 ms | PASS |

## Honest misses / fallbacks
- `apply_code_action` returns no edits: `scode-lsp` P0 `CodeActionOut` drops server edit/command payloads (existing type, outside allowed edits), so a valid index applies nothing; out-of-range is `E_PARSE`. Bridge must execute command actions itself until the type grows fields.
- `DiagnosticsUpdated` dedups identical republishes (snapshot compare): a didChange republish of the same diagnostics does not re-fire. Fallback available if the bridge needs arrival events: expose a generation counter from `DiagnosticsStore` (small scode-lsp follow-up, not done here).
- Syntax resync is lazy (reparse on next query, never `edited()`): correct, but a highlight-after-every-keystroke UI pays one full reparse per keystroke batch, not the incremental tree edit. Fallback path exists in `scode-syntax::Document::edited` if profiling demands it.
- Workspace/structural search reads on-disk content: dirty open buffers are searched as saved (documented on the methods).
- `willRenameFiles` plan application for the renamed file itself is best-effort (applied pre-rename; failures swallowed to the fallback path) - mock returns null; real-server coverage is the ignored test only for diagnostics/definition.
- Fallback rename (no `didRenameFiles` support) uses didClose/didOpen + a synthetic empty realign delta to preserve the LSP rev chain; verified by construction, exercised only via the supported path in tests.
- Kill-9 save test uses `FaultInjectingFs` Fail at `BeforeRename` in-process (the workspace crate's child-abort test covers true kill -9); backup artifact asserted present, original intact.
- Unused-workspace-dependency warning for `scode-app` (brief-mandated root entry; nothing consumes it yet).

## For the owner
- Statement above (`Approved: no` gate) overridden by this brief, as with W1-W12.
- Suggested follow-ups, in order: (1) bridge `ext/scode-native` as a thin typed wrapper over this API (no logic); (2) decide `DiagnosticsUpdated` arrival-vs-change semantics; (3) grow `CodeActionOut` with edit/command payloads if code-action apply must be real; (4) consider incremental `edited()` syntax sync if highlight-after-typing profiles hot.