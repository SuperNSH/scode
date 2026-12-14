// Track A - reference mining

- Status: research input, not a spec. Verified by reading files in the five clones named below.
- Owner: Track A research worker.
- Last updated: 2026-12-14.
- Depends on: `research/briefs/A-reference-mining.md`; this file is its only output.

Method and constraint note: all paths are relative to the repository root. References were read only; nothing under `references/` was modified. Two clones carry local agent instructions that would require editing files inside the clone (notably a README banner rule in the Zed clone); those were not followed because the brief and the user's explicit instruction ("write only the named output file, do not modify `references/`") win. Where a fact could not be verified in the checkout it is marked UNKNOWN with the next file to read.

## 1. Executive summary

- RSCode proves a full VS Code 1.150 workbench can run as one native GPUI process with extensions unchanged on a Bun JavaScript host, at a measured window budget of 0.66 s vs 1.10 s for VS Code 1.150.0 (`references/rscode/docs/performance.md`, "Budgets").
- RSCode's text model is the simplest of the set: `Vec<String>` lines, char columns, UTF-16 only at the extension-host boundary, one undo service for text and files (`references/rscode/native/crates/app/src/editor.rs::TextDocument`, `references/rscode/docs/editor.md`, "Positions and units").
- Zed's rope is a sum-tree of 128-byte chunks with u128 bitmaps for chars, UTF-16 units, newlines and tabs; bytes are primary, UTF-16 is derived (`references/zed/crates/rope/src/chunk.rs::Chunk`, `references/zed/crates/rope/src/rope.rs::Rope`).
- Zed's buffer is a collaborative CRDT-style fragment tree with Lamport timestamps, an undo map keyed by edit id, and stable anchors; that power is also its main transfer trap for a small single-user IDE (`references/zed/crates/text/src/text.rs::BufferSnapshot`, `references/zed/crates/text/src/text.rs::History`).
- VS Code's piece tree splits inserts at 65535 UTF-16 code units into a red-black tree over an append-only change buffer plus read-only original buffers, with per-buffer line-start arrays (`references/vscode/src/vs/editor/common/model/pieceTreeTextBuffer/pieceTreeBase.ts::PieceTreeBase`).
- Lapce delegates its buffer to two external crates pinned by git: `lapce-xi-rope` 0.4 and Floem's `floem-editor-core`; the in-tree `lapce-core` mostly re-exports the latter, so its chunk size and undo internals are UNKNOWN in this checkout (`references/lapce/Cargo.toml`, `references/lapce/lapce-core/src/lib.rs`).
- Incremental parsing splits three ways: Zed re-parses invalidated ranges in a syntax-map sum-tree with injection layers and a 16 KiB query cap (`references/zed/crates/language/src/syntax_map.rs::SyntaxMap`); RSCode runs tree-sitter on wasm in the background, latest-version-wins, in 1000-line chunks (`references/rscode/native/crates/treesitter/src/tokens.rs::CHUNK_SIZE_LINES`); Lapce applies `SyntaxEdit`s from rope deltas to Helix-derived layers (`references/lapce/lapce-core/src/syntax/mod.rs::Syntax::update`).
- LSP is a stdio JSON-RPC child process in every native editor, but the client lives in different places: Zed in `crates/lsp` + a 19k-line `lsp_store.rs`, Lapce in `lapce-proxy` behind a PSP shim, RSCode/VS Code inside JavaScript extensions, and ast-grep as a small server of its own (`references/zed/crates/lsp/src/lsp.rs::LanguageServer`, `references/lapce/lapce-proxy/src/plugin/psp.rs`, `references/ast-grep/crates/lsp/src/lib.rs`).
- Extension isolation is the sharpest license-plus-security divide: RSCode/VS Code extensions are full-trust JS in a separate process; Zed extensions are Wasm components gated by declared capabilities (`references/zed/crates/extension_host/src/capability_granter.rs::CapabilityGranter`); Lapce volts are legacy WASI modules with ambient directory and environment access (`references/lapce/lapce-proxy/src/plugin/wasi.rs::start_volt`).
- Rendering performance in all native editors comes from the same rule - shape and lay out only what is visible - enforced by gates in RSCode (scroll frame p95 under 8 ms) and by visible-line layouts in Zed (`references/rscode/docs/performance.md`, "Rules for hot paths"; `references/zed/crates/editor/src/element.rs`).
- Search divides by process model: VS Code and RSCode spawn ripgrep per search; Lapce and Zed search in-process (`grep-searcher`/`ignore` walk in Lapce, Aho-Corasick/`fancy-regex` in Zed); ast-grep walks in parallel and matches trees (`references/lapce/lapce-proxy/src/dispatch.rs::search_in_path`, `references/zed/crates/project/src/search.rs::SearchQuery`).
- License verdict: ast-grep (MIT), VS Code Code-OSS (MIT) and Lapce (Apache-2.0) code may be copied with notice; RSCode (Apache-2.0) likewise; Zed is GPL-3.0-or-later for most crates (211 of 231 counted `Cargo.toml` files) so Zed code is learn-from-only unless the receiving project accepts GPL-3.0-or-later for that component (`references/zed/README.md`, `references/ast-grep/LICENSE`, `references/lapce/LICENSE`, `references/vscode/LICENSE.txt`).

## 2. Per-project findings

### 2.1 RSCode - VS Code 1.150 in Rust + GPUI, extensions on Bun

Architecture: one native process owns every window on the GPUI main thread; each window also has a Bun extension-host child, shells sit behind ptys, search is one ripgrep process per search, and no wait for another process ever happens on the main thread (`references/rscode/ARCHITECTURE.md`, "Process model"). `app` is the only crate that depends on GPUI; the other crates are plain data/I/O so their tests need no window (`references/rscode/ARCHITECTURE.md`, "Crates"). GPUI itself is a fork, `gpui-fast`, with Retained Mode pinned in `native/Cargo.toml` and vendored under `native/vendor/gpui-fast` (`references/rscode/native/vendor/README.md`).

| Crate | Owns | Key evidence |
|---|---|---|
| `app` | Binary: workbench, editor, terminal, webviews, OS glue | `references/rscode/native/crates/app/Cargo.toml` |
| `exthost` | Extension-host parent: process, framing, RPC, session, scan/install | `references/rscode/native/crates/exthost/Cargo.toml` |
| `config` | Settings registry/layers, JSONC, URI, variables | `references/rscode/docs/settings-and-storage.md` |
| `files` | File service over providers, disk, watcher, glob, undoable ops | `references/rscode/docs/files-and-search.md` |
| `search` | File/text search over a ripgrep subprocess | `references/rscode/native/crates/search/src/ripgrep.rs::run` |
| `storage` | SQLite `state.vscdb` with cache, `storage.json`, profiles | `references/rscode/ARCHITECTURE.md`, "State and persistence" |
| `textmate` | TextMate grammars on Oniguruma (`onig` vendor copy) | `references/rscode/docs/README.md`, "Libraries that are not what you know" |
| `treesitter` | Wasm tree-sitter grammars, incremental trees, token store | `references/rscode/docs/tree-sitter.md` |
| `diff`, `ghostty_vt`, `pixeldiff` | Diff; terminal screen via libghostty-vt; screenshot compare | `references/rscode/ARCHITECTURE.md`, "Crates" |

#### Q1 Text buffer (RSCode)

- Structure: `TextDocument.lines: Vec<String>`, one `String` per line, plus encoding, EOL, language, indentation and a `Tokenization` (`references/rscode/native/crates/app/src/editor.rs::TextDocument`).
- A `TextModel` wraps the document with `version_id: u32` (1 at open, +1 per content change), its undo service handle, indent guides, markers, semantic tokens and an edit log `(version, start, end, new_end)` so sibling editors can follow (`references/rscode/native/crates/app/src/editor.rs::TextModel`).
- Sharing is `Rc<RefCell<TextModel>>` (`SharedModel`): single-threaded by construction (`references/rscode/native/crates/app/src/editor.rs::SharedModel`).
- Indexing: position = 0-based line + column counted in chars; upstream counts 1-based lines and UTF-16 units; conversion only at the host boundary (`references/rscode/docs/editor.md`, "Positions and units").
- Edit API: all text changes go through `execute_edits`/`execute_commands` in `editor/edit.rs`, which update version, undo stack, tokens and edit log and return `ContentChanged`; overlap between cursors' commands has defined loser semantics (`references/rscode/native/crates/app/src/editor/edit.rs::execute_edits`).
- Undo: one window-wide `UndoRedoService`; models push `SingleModelEditStackElement`s (before/after cursor states, applied edits, alternative version) beside Explorer file operations, so text and file undo share one order (`references/rscode/native/crates/app/src/editor/edit_stack.rs::SingleModelEditStackElement`).
- Multi-cursor: each `OpenEditor` owns `selections: Vec<Selection>` (primary first, `last_added` wins direction merges, per-cursor leftovers for vertical motion) (`references/rscode/native/crates/app/src/editor.rs::OpenEditor`).
- Limits: a document past 20 MB or 300,000 lines gets no tokenization backend (`references/rscode/docs/tree-sitter.md`, "Limits"); typing gate is under 16 ms/edit p95 on a 50,000-line file (`references/rscode/docs/performance.md`, "Frame times").

#### Q2 Incremental parsing (RSCode)

- Tree-sitter runs VS Code's own four wasm grammars (css, typescript, ini, regex) on one wasmtime engine; parsers are pooled (`MAX_IDLE_PARSERS` = 4, about 1.4 MB store each, 0.5 ms with module cache vs 5.5 ms without) because each parser needs its own wasm store (`references/rscode/docs/tree-sitter.md`, "Parsers and the engine"; `references/rscode/port/notes.md`, "Tree-sitter core").
- Threading: `handle_content_change` only queues edits; `parse` on a background thread returns `Ok(None)` if a newer version arrived, stopped via tree-sitter's progress callback - latest wins, nothing waits (`references/rscode/docs/tree-sitter.md`, "Threads").
- Injections: none. Upstream 1.148 `_getInjectionCaptures` returns nothing and `getInjectionTrees` is a TODO; the port matches (`references/rscode/docs/tree-sitter.md`, header; this clone's upstream at `references/vscode/src/vs/editor/common/model/tokens/treeSitter/treeSitterTokenizationImpl.ts::_getInjectionCaptures` has the injection path present but the RSCode port does not implement it).
- Invalidation: queued edits are applied to a working tree at parse time; published `ParsedTree`s are immutable per version; changed-node clipping (`clip_to_changed_nodes`) cuts whole-tree changes to the top-level children touched, fixing upstream's whole-document retokenize on every other keystroke at a line start in large INI files (`references/rscode/docs/tree-sitter.md`, "From edits to changed ranges").
- Highlight strategy: tokens are produced per viewport or per `CHUNK_SIZE_LINES` = 1000-line chunk because capture-to-token cost is quadratic in captures per call; viewport guess uses a throwaway parse (`references/rscode/native/crates/treesitter/src/tokens.rs::CHUNK_SIZE_LINES`, `references/rscode/docs/tree-sitter.md`, "From captures to tokens").
- Caching: wasmtime module cache under `<user data>/CachedData/tree-sitter` (TypeScript grammar 6.5 ms cached vs about 30 ms compiled); token store is a 2-3 tree whose lists hold up to 3 children inline in 64 bytes, halving heap vs upstream (22 MB vs TextMate 23 MB on a 52,000-line file) (`references/rscode/port/notes.md`, "Tree-sitter core"; `references/rscode/docs/tree-sitter.md`, "Token store").
- TextMate path: tokenizes lines in view on the frame, the rest in 1 ms slices between frames; never whole-file on the main thread (a comment at line 49000 once took 5.3 s, 13 ms after the rule) (`references/rscode/docs/performance.md`, "Tokenization"; `references/rscode/docs/editor.md`, "Tokens and colors").

#### Q3 LSP (RSCode)

- There is no native LSP client: language features are requests to the extension host (`HostSync::call`), and real language servers are spawned by JavaScript extensions as children of the host (`references/rscode/docs/editor.md`, "Language features"; `references/rscode/ARCHITECTURE.md`, "Process model").
- Lifecycle/transport therefore inherit VS Code's: Bun process per window over a Unix socket (named pipe on Windows), 13-byte `PersistentProtocol` frames, `rpcProtocol` messages with JSON/binary args, proxy ids generated from upstream's protocol file (`references/rscode/docs/extension-host.md`, "Wire format").
- Correlation/cancellation: `call` returns a receiver per request; `call_cancellable` cancels in the host when the receiver is dropped; late answers are dropped by version check or moved through the edit log (`references/rscode/docs/extension-host.md`, "Calls the port makes"; `references/rscode/docs/editor.md`, "Language features").
- Document sync: edits reach the host through one ordered queue (`HostSync`); chars convert to UTF-16 only at this boundary (`references/rscode/docs/extension-host.md`, "Calls the port makes"). Sync-kind negotiation itself lives in the JS extension/languageclient, not in RSCode: UNKNOWN here; next file would be the bundled `vscode-languageserver-protocol` types under the upstream checkout.
- Diagnostics debounce: language-feature request timing follows upstream's debounce (`language_feature_debounce.rs`); the file exists but its numeric delays were not read: UNKNOWN, next file `references/rscode/native/crates/app/src/language_feature_debounce.rs`.
- Multi-server: routing is whatever each extension registers through `MainThreadLanguageFeatures`; RSCode adds no router of its own (`references/rscode/ARCHITECTURE.md`, "Layers inside app" mapping table).

#### Q4 Extensions (RSCode)

- Process model: upstream's own extension-host JS, bundled by `port/tools/build-exthost` with small patches, running on Bun 1.4.5 with `--node` as the control runtime; one host per window, killed on drop (`references/rscode/docs/extension-host.md`, "The host process").
- RPC boundary: three documented paths per host call - session-thread (`Path` session), blocking cross-to-main-thread, or forwarded - named in one `route` table; a wrong choice on the blocking path deadlocks because the session thread is the reader (`references/rscode/docs/extension-host.md`, "Host calls the port answers").
- Ordering invariant: one queue, one order; the host must see "document opened" before a request about it, and an edit before a dependent reply (`references/rscode/docs/extension-host.md`, invariants).
- API surface: the full upstream `vscode` API plus proposed APIs gated per extension (`references/rscode/docs/extensions.md`); contributions (menus, keybindings, settings, grammars, themes, views) are built from scanned `package.json` manifests before any host runs (`references/rscode/docs/extension-host.md`, "Extensions as data").
- Startup cost, measured: extension host about 75-78 MiB footprint at 90 s in the whole-app bench, and the first frame never waits for it (`references/rscode/docs/performance.md`, budgets table; `references/rscode/ARCHITECTURE.md`, "Startup").
- Failure isolation: process isolation only. A crashed host loses all its extensions; restart explicitly disposes named registrations, and any registration a feature forgets to name survives the restart - a documented trap (`references/rscode/docs/extension-host.md`, "Extensions as data").
- Reach: full-trust JS with host-mediated filesystem/settings/storage/ secrets/search, plus whatever the extension spawns itself (git, language servers are its children) (`references/rscode/ARCHITECTURE.md`, "Process model").

#### Q5 Rendering (RSCode)

- Element/text pipeline: GPUI element tree per view; `Workbench::render` builds the part grid; the editor shapes only lines in view through `editor_view.rs::editor_lines`, with injected text (inlay hints, ghost text) shifting later x positions via one line-layout module (`references/rscode/docs/editor.md`, "The view").
- Damage/redraw: Retained Mode - a cached part view redraws only after `cx.notify()`; notifying the whole `Workbench` redraws every part, so the rule is notify the smallest view, with render-count tests that fail if a scroll in one part draws another (`references/rscode/docs/workbench.md`, "Layout"; `references/rscode/native/crates/app/src/workbench/part_view/tests.rs`).
- Virtualization: lists and trees draw only rows in view (800 Explorer rows once cost 190 ms/frame before this); out-of-view rows become height spacers (`references/rscode/docs/workbench.md`, "Lists").
- Fonts/text: GPUI text system; no I/O in render; values measured in paint and read by the next render must go through `part_view::redraw_after_frame` or the cached frame goes stale - a trap hit four separate times (`references/rscode/docs/workbench.md`; `references/rscode/port/notes.md`, "GPUI on gpui-fast").
- IME: OS text input (IME, dead keys) arrives via GPUI's input handler in `workbench/text_input.rs` after keybindings, with marked-text replacement and candidate-window caret bounds (`references/rscode/docs/editor.md`, "The view"; `references/rscode/native/crates/app/src/workbench/text_input.rs`).
- Accessibility: GPUI builds an AccessKit tree; an element exists for assistive tech only with id + role; stable ids across frames; live regions via `aria_alert`/`aria_status`; page-copy work gated on `Window::is_a11y_active` so non-a11y users pay nothing (`references/rscode/docs/accessibility.md`).

#### Q6 Workspace/FS (RSCode)

- File model: provider interface `FileSystem`; `Disk` for `file:`; extension providers answer through the host; errors keep upstream's JS error names/messages because API tests match on them (`references/rscode/docs/files-and-search.md`, "What is where").
- Watcher: `notify`-based, batched with a fixed 75 ms window from the first event, coalesced (create+delete dropped, delete+create becomes Updated), suspended-and-restarted on failure (max 5 restarts, never for ENOSPC/EMFILE); callback must only send, never touch the workbench (`references/rscode/native/crates/files/src/watcher.rs::Watcher`).
- Search: one ripgrep process per search, folders sequential; `rg --files` filtered in-process, `rg --json` grouped by file, default limit 20000 match ranges; `!`-exclude exceptions run a second `--no-ignore` pass by design; symlink-loop overflow retries without following links; cancellation kills the child - dropping the GPUI task does not (`references/rscode/docs/files-and-search.md`, "Search").
- Config layering: defaults, policy, user, workspace, folder merged in `config` crate; `Arc<Mutex<Settings>>` shared with the session thread, locks short and never held across awaits (`references/rscode/ARCHITECTURE.md`, "State and persistence").
- Save/conflict: working-copy backups for hot exit; watcher batches are treated as "something changed", consumers re-read/stat; a delete is believed only after 100 ms (`references/rscode/ARCHITECTURE.md`; `references/rscode/docs/files-and-search.md`, watcher traps).

#### Q7 Performance tactics and traps (RSCode)

Transferable, measured tactics: no I/O or whole-document work on the main thread in hot paths; work proportional to the viewport; compute once at state change (compiled regexes, cached folder listings by mtime, cached `config.*` context keys); notify the smallest view; tokenize/ parse in 1 ms slices or on the background executor, viewport chunk first (`references/rscode/docs/performance.md`, "Rules for hot paths"). Measured regressions that taught each rule: 14 regexes compiled per row made a settings scroll frame 37 ms (3.3 ms after); a folder read per `key_context` made Explorer frames 36 ms; a whole-workbench notify on an inlay-hint answer redrew every part on 78 of 87 scroll frames (`references/rscode/port/notes.md`, "Benchmarks"). Whole-app numbers vs VS Code 1.150.0 (budget / measured median basis in `port/budgets.json`): window 0.66 s, ready 2.89 s, quit 0.13 s, peak footprint 228 MiB, footprint at 90 s 207 MiB, exthost 78 MiB (`references/rscode/docs/performance.md`, budgets table). Tokenization bench on a 52,193-line TS file: TextMate whole-file 4.98 s vs tree-sitter 0.70 s (off-main-thread); first 50 lines colored 2.52 ms vs 1.73 ms; grammar load 24.6 ms vs 63.3 ms (`references/rscode/docs/performance.md`, "Tokenization benchmark"). Traps: retained-mode stale frames; forked GPUI/Bun/libghostty-vt drift (each pinned, each patch listed); wasmtime adds about 9.2 MB stripped binary and a parser store per pooled parser (`references/rscode/port/notes.md`, "Tree-sitter core"); `unsafe` is confined to `app`/`exthost` OS glue with a SAFETY inventory and `#![forbid(unsafe_code)]` in the nine pure crates (`references/rscode/docs/memory-safety.md`).

#### Q8 License (RSCode)

- SPDX: Apache-2.0 (`references/rscode/LICENSE.txt`).
- Own code: copyable under Apache-2.0 with notice. Vendored gpui-fast is Apache-2.0 per its README in the vendor tree (`references/rscode/native/vendor/README.md`).
- Embedded upstream VS Code files are MIT (their own headers), but the port's build reads an upstream checkout that is not in this repo as `upstream/`; treat that checkout under the VS Code MIT terms below.
- Safe to depend on: the port's crates are workspace-internal, not published crates.io packages in this checkout; depending means vendoring the workspace, which Apache-2.0 permits.

### 2.2 Lapce - Floem UI, proxy process, WASI volts

Architecture: four workspace members - `lapce-app` (Floem UI, reactive signals), `lapce-proxy` (separate process: files, watcher, search, LSP/plugin hosting), `lapce-rpc` (JSON-RPC over stdio between them), `lapce-core` (syntax, language, lens; mostly re-exports `floem-editor-core`) (`references/lapce/Cargo.toml`; `references/lapce/lapce-core/src/lib.rs`). Floem and floem-editor-core are pinned to git rev `9721065...` in the workspace manifest, not vendored in this clone.

| Crate | Owns | Key evidence |
|---|---|---|
| `lapce-app` | Floem windows/views, `Doc`, editor glue, panels | `references/lapce/lapce-app/src/doc.rs::Doc` |
| `lapce-proxy` | Disk, watcher, search, buffer save, plugin/LSP hosting | `references/lapce/lapce-proxy/src/dispatch.rs` |
| `lapce-rpc` | Core/proxy/plugin RPC types, stdio transport, `RequestId = u64` | `references/lapce/lapce-rpc/src/lib.rs` |
| `lapce-core` | Syntax layers, languages, `Lens`, encoding helpers | `references/lapce/lapce-core/src/syntax/mod.rs::Syntax` |

#### Q1 Text buffer (Lapce)

- Structure: `lapce_xi_rope::Rope` + `RopeDelta` (xi-rope lineage), consumed in `lapce-app` through Floem's editor `Buffer`/`Document` traits (`references/lapce/lapce-app/src/doc.rs`, imports).
- Chunk size: UNKNOWN in this checkout. `lapce-xi-rope = "0.4"` is an external crates.io dependency (`references/lapce/Cargo.toml`, workspace dependencies); xi-rope's chunk constant normally lives in that crate's `rope.rs`. Next file to read: the `lapce-xi-rope` 0.4 crate source at the version in `references/lapce/Cargo.lock`.
- Indexing: byte offsets in the rope/LSP layer with explicit `offset_utf16_to_utf8` conversion for LSP (`references/lapce/lapce-core/src/encoding.rs`; `references/lapce/lapce-proxy/src/plugin/psp.rs`, imports). Editor positions go through Floem's `Cursor`/affinity types re-exported via `lapce-core` (`references/lapce/lapce-core/src/lib.rs`).
- Edit API: `Doc` applies `(Rope, RopeDelta, InvalLines)` tuples and updates styles/diagnostics/find/inlay state from each delta (`references/lapce/lapce-app/src/doc.rs::Doc::apply_deltas`).
- Undo model: UNKNOWN in-tree - it lives in `floem-editor-core`'s `Buffer` (re-exported wholesale). Next file to read: floem rev `9721065...`, `crates/editor_core/src/buffer.rs`. The in-tree `history.rs` is only a `DocumentHistory` wrapper holding a `Buffer` (`references/lapce/lapce-app/src/history.rs`).
- Multi-cursor/selection: `Selection`/`InsertDrift` from the same floem-editor-core re-export; `Doc` carries find occurrences as a `Selection` (`references/lapce/lapce-app/src/doc.rs`).

#### Q2 Incremental parsing (Lapce)

- Parser: native `tree-sitter` 0.22.6 crate; grammars are loaded by symbol name (`tree_sitter_<grammar_fn>`) from a grammars directory via `libloading` - i.e. shared-library grammars, not wasm (`references/lapce/lapce-core/Cargo.toml`; `references/lapce/lapce-core/src/language.rs::load_grammar`, symbol built at `format!("tree_sitter_{}")`).
- Incremental edit: `SyntaxEdit` converts rope insert/delete deltas to `tree_sitter::InputEdit`s (`references/lapce/lapce-core/src/syntax/edit.rs`); `Syntax::update` applies them, then re-parses layers with the previous tree when `had_edits` (`references/lapce/lapce-core/src/syntax/mod.rs::SyntaxLayers::update`).
- Layers/injections: `LanguageLayer`s in a `HopSlotMap`, each with included ranges and depth; injection languages resolved from `InjectionLanguageMarker::Name`/`Filename` (`references/lapce/lapce-core/src/syntax/mod.rs::LanguageLayer`).
- Invalidation/highlight range: highlighting iterates only the requested slice via `highlight_iter` over layers, Helix-derived (`references/lapce/lapce-core/src/syntax/mod.rs::Syntax::highlight_iter`; header credits Helix, MPL).
- Cancellation: `parser.set_cancellation_flag` behind an `unsafe` call with an `AtomicUsize` flag per parse (`references/lapce/lapce-core/src/syntax/mod.rs::LanguageLayer::parse`).
- Text feeding: a `TextProvider` adapter iterates rope chunks by byte range, so tree-sitter never needs a contiguous copy (`references/lapce/lapce-core/src/syntax/util.rs::RopeProvider`).
- Token caching: highlight configurations are cached per language behind `ArcSwap` name tables (`references/lapce/lapce-core/src/syntax/highlight.rs::get_highlight_config`). No chunked background highlight scheduler was found in-tree: the parse/highlight call is synchronous on the editor path - treat whole-file highlight cost on huge files as a Lapce weakness vs RSCode/Zed.

#### Q3 LSP (Lapce)

- Client location: `lapce-proxy`, two layers - `plugin/lsp.rs::LspClient` (real stdio server process) fronted by `plugin/psp.rs`, a Lapce plugin protocol that presents LSP-shaped requests/notifications to both WASI volts and spawned plugins (`references/lapce/lapce-proxy/src/plugin/lsp.rs::LspClient`; `references/lapce/lapce-proxy/src/plugin/psp.rs`).
- Lifecycle: `initialize` sends `InitializeParams` with workspace folders and client capabilities, then `Initialized`; shutdown is a no-op stub in the WASI volt path (`references/lapce/lapce-proxy/src/plugin/wasi.rs::Plugin::initialize`).
- Correlation: `server_pending: Arc<Mutex<HashMap<Id, ResponseHandler>>>` in PSP and `pending` maps keyed by `u64` RequestId in the RPC layer; responses remove and invoke the handler (`references/lapce/lapce-proxy/src/plugin/psp.rs`; `references/lapce/lapce-rpc/src/core.rs::RpcHandler`).
- Cancellation: LSP `$/cancelRequest` types are imported from `lsp-types` in PSP; an explicit drop-cancels-task mechanism like Zed's was not verified: UNKNOWN, next file `plugin/psp.rs` around its `CancelParams` use.
- Document sync: negotiated per server (`TextDocumentSyncKind`); FULL sends whole text, INCREMENTAL sends one `content_change` whose range is converted UTF-16 to UTF-8, NONE sends nothing (`references/lapce/lapce-proxy/src/plugin/lsp.rs`, sync-kind match; `references/lapce/lapce-proxy/src/plugin/psp.rs`, `sync_kind`). The pending-change slot is an `Arc<Mutex<Option<...>>>` pair, consistent with coalescing edits while a change is in flight; the exact coalescing rule was not read end-to-end: partial.
- Diagnostics: `PublishDiagnostics` notifications flow PSP to app; a debounce timer was not found in the inspected files: UNKNOWN, next file `references/lapce/lapce-proxy/src/plugin/psp.rs` (diagnostics handler) and `lapce-app/src/doc.rs::update_diagnostics`.
- Multi-server: one `LspClient` per spawned server config, routed by `DocumentFilter` (language/pattern), plus DAP servers through the same proxy pattern (`references/lapce/lapce-proxy/src/plugin/dap.rs`).

#### Q4 Extensions (Lapce)

- Two plugin kinds share the PSP host: WASI "volts" (`.wasm` from `volt.toml` metadata) and spawned-process plugins speaking the same JSON-RPC (`references/lapce/lapce-proxy/src/plugin/wasi.rs::load_all_volts`; `references/lapce/lapce-rpc/src/plugin.rs::VoltMetadata`).
- Wasm model: legacy wasmtime `Module::from_file` + `Linker`, WASI stdio implemented with `wasi_common` shared pipes (`WasiPipe`, non-seekable), one OS thread per volt pumping `handle_rpc` (`references/lapce/lapce-proxy/src/plugin/wasi.rs::start_volt`).
- RPC boundary: guest writes JSON lines to stdout; host callbacks `lapce.host_handle_rpc` / `host_handle_stderr` read them back; requests enter via an unbounded crossbeam channel (`references/lapce/lapce-proxy/src/plugin/wasi.rs::start_volt`).
- Reach/capabilities: the volt gets a preopened ambient directory of its own folder at `/`, inherits the environment plus `VOLT_OS`/`VOLT_ARCH`/`VOLT_LIBC`/`VOLT_URI`, and an experimental HTTP linker allowing all hosts with 100 concurrent requests - capability gating is far weaker than Zed's (`references/lapce/lapce-proxy/src/plugin/wasi.rs::start_volt`).
- Startup/failure: load failures per volt are logged and skipped at catalog time; but instantiation uses `.unwrap()` on the pump thread, so a bad module can panic that thread rather than fail cleanly (`references/lapce/lapce-proxy/src/plugin/wasi.rs::start_volt`).
- API surface: LSP-shaped (`psp-types` Request/Notification enums) plus host requests for styles, code lens, etc.; plugins can register language servers, debuggers and commands through PSP (`references/lapce/lapce-proxy/src/plugin/psp.rs`, imports).

#### Q5 Rendering (Lapce)

- Pipeline: Floem reactive UI; documents are `RwSignal<Buffer>`-style state and views call `compute_screen_lines` for the visible region (`references/lapce/lapce-app/src/doc.rs`; `references/lapce/lapce-app/src/editor.rs::compute_screen_lines`).
- Text/layout/IME: delegated to Floem's editor view (`TextLayout`, `PreeditData`, phantom text types imported in `doc.rs`); exact shaping, font fallback and IME candidate placement live in the external floem-editor-core: UNKNOWN in this checkout, next file floem rev `9721065...`, `crates/editor_core/src/view.rs`.
- Damage strategy: delta-driven invalidation (`InvalLines` from each `RopeDelta`) rather than retained-view caching; styles/diagnostics are re-derived per delta (`references/lapce/lapce-app/src/doc.rs::apply_deltas`).
- Accessibility: Floem `ViewId`-based views; no a11y tree evidence found in the inspected app files: UNKNOWN, next file would be floem's accessibility support at the pinned rev.

#### Q6 Workspace/FS (Lapce)

- Watcher: proxy-side `notify::RecommendedWatcher` on its own thread with `WatchToken` routing and optional path filters; separate tokens for open files vs workspace (`references/lapce/lapce-proxy/src/watcher.rs::FileWatcher`; `references/lapce/lapce-proxy/src/dispatch.rs::handle_fs_events`).
- Search: in-process, not a ripgrep subprocess - `grep-searcher` `SearcherBuilder` over an `ignore::Walk` of the workspace, on a worker thread with an `AtomicU64` job-id expiry check per file/line; lines over 200 chars are truncated to 100 chars each side of the match for display (`references/lapce/lapce-proxy/src/dispatch.rs::search_in_path`).
- File model/save: proxy `buffer.rs::save(rev, create_parents)` rejects read-only saves; app autosaves on a config interval timer (`references/lapce/lapce-proxy/src/buffer.rs::save`; `references/lapce/lapce-app/src/doc.rs::check_auto_save`).
- Conflict handling: `handle_file_changed` reloads the document only when pristine; a dirty buffer silently keeps local edits (no merge UI found in inspected code) (`references/lapce/lapce-app/src/doc.rs::handle_file_changed`).
- Config layering: `lapce-app/src/config.rs` + `defaults/` TOML themes/ keymaps; exact merge order not read: UNKNOWN, next file `references/lapce/lapce-app/src/config.rs`.

#### Q7 Performance tactics and traps (Lapce)

- Tactics: app/proxy process split keeps disk, search and LSP off the UI thread; rope-chunk text feeding avoids contiguous copies for tree-sitter; search expiry checks abandon stale jobs cheaply; delta-scoped style/diagnostic updates (`references/lapce/lapce-proxy/src/dispatch.rs`; `references/lapce/lapce-core/src/syntax/util.rs::RopeProvider`).
- Traps: the real editor core is an unvendored git dependency, so perf behaviour cannot be audited from this clone; synchronous highlight on the edit path; `inherit_env` + allow-all HTTP in volts; `.unwrap()` in volt instantiation; dirty-buffer external-change handling is keep-local with no visible conflict path.
- `unsafe`: at least the tree-sitter cancellation-flag call; the rest sits in the external floem-editor-core: UNKNOWN here.

#### Q8 License (Lapce)

- SPDX: Apache-2.0 for the workspace (`references/lapce/Cargo.toml`, `workspace.package.license`; `references/lapce/LICENSE`).
- Caveat: `lapce-core/src/syntax/mod.rs` and `highlight.rs` headers say much of the code is modified from Helix under MPL. File-level MPL obligations for those derived files must be checked before copying; do not assume the whole tree is plain Apache-2.0.
- Dependable crates in-tree: `lapce-rpc`, `lapce-core` (Apache-2.0, subject to the Helix caveat); `lapce-xi-rope` and floem-editor-core are external deps whose licenses are not in this clone: check their own LICENSE files before depending.

### 2.3 Zed - GPUI editor, CRDT buffer, Wasm-component extensions

Architecture: 239 crates under `crates/` spanning editor on GPUI, collaboration, language/LSP, Wasm extensions, git, terminal and AI features (`ls references/zed/crates` = 239 entries in this checkout). GPUI sources are not present under `references/zed/crates/gpui` in this clone (only `gpui_tokio` is), so GPUI internals below are marked by their call sites in-tree.

| Crate | Owns | Key evidence |
|---|---|---|
| `rope` | Sum-tree rope, 128-byte chunks, bitmaps | `references/zed/crates/rope/src/rope.rs::Rope` |
| `text` | Collaborative buffer, fragments, history, anchors, selections | `references/zed/crates/text/src/text.rs::Buffer` |
| `sum_tree` | Ordered sum-tree substrate (not inspected in depth) | `references/zed/crates/text/src/text.rs`, imports |
| `language` | Languages, syntax map, buffer glue, highlight cache | `references/zed/crates/language/src/syntax_map.rs::SyntaxMap` |
| `editor` | Editor widget, display map, element/painting | `references/zed/crates/editor/src/element.rs` |
| `lsp` | JSON-RPC stdio client, server lifecycle | `references/zed/crates/lsp/src/lsp.rs::LanguageServer` |
| `project` | Workspace, `LspStore` routing/sync, search queries | `references/zed/crates/project/src/lsp_store.rs` |
| `extension_host` | Wasm component host, capabilities, store | `references/zed/crates/extension_host/src/wasm_host.rs::WasmHost` |
| `worktree`/`fs` | Background scan, ignore stack, OS watcher | `references/zed/crates/worktree/src/worktree.rs::Worktree` |

#### Q1 Text buffer (Zed)

- Structure: `Rope { chunks: SumTree<Chunk> }`; `Chunk` holds a 128-byte heapless string (`MAX_BASE = u128::BITS`; 16 in tests where `Bitmap = u16`) plus four bitmaps: char starts, UTF-16 length (surrogate-pair bytes mark a second unit), newlines, tabs; `MIN_BASE` is half of max (`references/zed/crates/rope/src/chunk.rs::Chunk`).
- Chunk build: `Chunk::new` scans in 8-byte sub-chunks packing the bitmaps (`references/zed/crates/rope/src/chunk.rs::Chunk::new`).
- Indexing: byte offsets primary; `Point` = (row, byte column); `PointUtf16`/`OffsetUtf16` conversions with clipping against chunk bitmaps (`references/zed/crates/rope/src/point.rs`, `references/zed/crates/rope/src/point_utf16.rs`, `references/zed/crates/rope/src/rope.rs::clip_point_utf16`).
- `Rope::replace` rebuilds via cursor `slice(..start)` + push + `suffix()`; `append` merges sub-minimum chunks (`references/zed/crates/rope/src/rope.rs::Rope::replace`).
- Buffer: `BufferSnapshot { visible_text, deleted_text: Rope, fragments: SumTree<Fragment>, insertions, undo_map, version: clock::Global }`; a `Fragment` carries visibility, Lamport timestamp, `insertion_offset: u32`, `len: u32`, `max_undos` (`references/zed/crates/text/src/text.rs::BufferSnapshot`, `references/zed/crates/text/src/text.rs::Fragment`).
- Edit API: `edit`/`apply_ops` over `Operation::{Edit, Undo}` with a `RopeBuilder` that rebuilds visible/deleted ropes and fragments; deferred ops queue per replica (`references/zed/crates/text/src/text.rs::Buffer::apply_op`).
- Undo: `History { undo_stack, redo_stack: Vec<HistoryEntry> }`; transactions group within 300 ms (`group_interval`); undo is a count increment in `UndoMap` per edit id - fragments flip visibility rather than being physically removed, so undo/redo to arbitrary transactions (`undo_to_transaction`) is natural (`references/zed/crates/text/src/text.rs::History::new`, `references/zed/crates/text/src/undo_map.rs`).
- Limits: single insertions split at `MAX_INSERTION_LEN = u32::MAX` in production (16 in tests), keeping fragment offsets `u32` (`references/zed/crates/text/src/text.rs::MAX_INSERTION_LEN`).
- Multi-cursor/selection: `Selection<T> { id, start, end, reversed, goal }` generic over anchor/point/offset, with head/tail semantics; editor maintains a `SelectionsCollection` over anchors (`references/zed/crates/text/src/selection.rs::Selection`; `references/zed/crates/editor/src/selections_collection.rs`).
- Anchors: `Anchor { timestamp, offset, bias }` resolves across edits and versions; `anchor_before/after/at` and `can_resolve` are the stable-position API (`references/zed/crates/text/src/text.rs::BufferSnapshot::anchor_at_offset`; `references/zed/crates/text/src/anchor.rs`).

#### Q2 Incremental parsing (Zed)

- Integration: tree-sitter via `Language { config, ts_language }` grammars loaded as wasm (`WasmStore`/wasmtime imports) or native languages; parser pool behind `with_parser` (`references/zed/crates/language/src/language.rs`, imports and `Language::new_with_id`).
- Syntax map: `SyntaxMap` is a sum-tree of layers with a `parsed_version: clock::Global`; `reparse` takes `edits_since(parsed_version)` as invalidated ranges and re-parses only those (`references/zed/crates/language/src/syntax_map.rs::SyntaxMap::reparse_`).
- Injections: first-class. `InjectionGroupKey::{Combined, Host}` groups matches into shared layers; layers whose language is not yet loaded are `Pending` and set `contains_unknown_injections`, which triggers a follow-up reparse once the language registered (`references/zed/crates/language/src/syntax_map.rs::get_injections`).
- Parse budgets/timeout: `MAX_BYTES_TO_QUERY = 16 * 1024` caps a query window around a point; `reparse_with_timeout` (+ sync parse timeout in the buffer, 1 ms blocking budget documented at `Buffer::reparse`) aborts via tree-sitter progress callback, then a background task completes the parse and re-parses again if edits landed meanwhile (`references/zed/crates/language/src/syntax_map.rs::parse_text`; `references/zed/crates/language/src/buffer.rs::Buffer::reparse`).
- Highlight range strategy: `get_highlights(range)` serves the visible range from `cached_highlight_runs` (keyed in `language_core::highlight_cache`, entry cap `MAX_TEXT_HIGHLIGHT_ENTRY_BYTES`) or computes chunk highlights; chunks are `MAX_ROWS_IN_A_CHUNK = 50` rows / `MAX_BYTES_TO_HIGHLIGHT_IN_A_CHUNK = 4 * MAX_BYTES_TO_QUERY` (`references/zed/crates/language/src/buffer.rs::BufferSnapshot::get_highlights`; `references/zed/crates/language/src/buffer.rs::MAX_ROWS_IN_A_CHUNK`).
- Token caching: resolved highlight runs are cached per text key and reused when a new range is a subrange of the old one (`references/zed/crates/language/src/buffer.rs`, highlight-run reuse).

#### Q3 LSP (Zed)

- Client: `LanguageServer` owns a stdio child process with `Content-Length` framing, `next_id: AtomicI32` allocated with `SeqCst fetch_add`, pending response handlers, and string/inbound message pump tasks (`references/zed/crates/lsp/src/lsp.rs::LanguageServer`).
- Correlation/cancellation: `request_internal` allocates the id, registers a oneshot handler, and a `cancel_on_drop` guard sends `$/cancelRequest` if the awaiting task is dropped; incoming `$/cancelRequest` from the server cancels pending tasks by id (`references/zed/crates/lsp/src/lsp.rs::LanguageServer::request_internal`).
- Lifecycle bounds: request timeout default 120 s (`DEFAULT_LSP_REQUEST_TIMEOUT`); shutdown timeout 5 s (`SERVER_SHUTDOWN_TIMEOUT`) including bounded output draining (`references/zed/crates/lsp/src/lsp.rs`, constants and `LanguageServer::shutdown`).
- Document sync: `LspStore` (19,182 lines in this checkout) decides per buffer/server via `text_document_sync_kind_for_buffer`, then sends FULL text or an incremental `build_change()` under `DidChangeTextDocument`, versioned per buffer (`references/zed/crates/project/src/lsp_store.rs::text_document_sync_kind_for_buffer`).
- Diagnostics: push diagnostics are grouped per `LanguageServerId` (`DiagnosticSet`); pull diagnostics debounce is a setting (`lsp_pull_diagnostics.debounce_ms`, default 50, 0 disables) and inline diagnostics refresh debounce defaults to 150 ms (`references/zed/crates/project/src/project_settings.rs::LspPullDiagnosticsSettings`).
- Multi-server routing: adapters per language name register one or more servers (`LanguageServerName`); capabilities from all servers on a buffer are merged for features, diagnostics stay attributed per server (`references/zed/crates/language/src/language.rs::LanguageServerName`; `references/zed/crates/language/src/diagnostic_set.rs`).

#### Q4 Extensions (Zed)

- Process/Wasm model: extensions are WebAssembly components (`Component::from_binary` on a shared wasmtime `Engine`), not processes; the guest surface is the WIT-based `extension_api` crate exporting an `Extension` trait (language-server command/config, labels, slash commands, context servers, DAP lookup) (`references/zed/crates/extension_host/src/wasm_host.rs::WasmHost::load_extension`; `references/zed/crates/extension_api/src/extension_api.rs::Extension`).
- RPC boundary: wasmtime component calls into host state `WasmState` with a `CapabilityGranter`; WASI filesystem is preopened only for the extension work directory subtree (`references/zed/crates/extension_host/src/wasm_host.rs`, `WasmState` and preopened-dir construction).
- API surface / reach: extensions register grammars, languages, language servers, themes, icon themes, snippets, context servers and debug adapters from their manifest; they cannot touch buffers or UI directly - everything goes through host functions (`references/zed/crates/extension_host/src/extension_host.rs`, manifest registration).
- Capabilities: process exec, file download and npm install each require a matching granted capability in settings AND a declaration in the manifest; wildcards exist but must be granted (`references/zed/crates/extension_host/src/capability_granter.rs::CapabilityGranter`).
- Startup/failure: wasm bytes are fully parsed before the API version is returned specifically to avoid a wasmtime panic on invalid bytes; a failing extension emits `ExtensionFailedToLoad` and does not take down the host (`references/zed/crates/extension_host/src/wasm_host.rs::parse_wasm_extension_version`; `references/zed/crates/extension_host/src/extension_host.rs`, load loop).

#### Q5 Rendering (Zed)

- Pipeline: GPUI elements; the editor is one large `Element` whose layout produces `line_layouts: Vec<LineWithInvisibles>` for the visible rows only, shaping each fragment with `window.text_system().shape_line(.., &[TextRun{..}])` (`references/zed/crates/editor/src/element.rs`, shaping sites).
- Damage/redraw: GPUI entity `cx.notify()` granularity (framework source not in this clone: UNKNOWN internals, next file is the `gpui` dependency source pinned in `references/zed/Cargo.lock`); the editor itself repaints decorations/blame/inlines from the layout it just computed (`references/zed/crates/editor/src/element.rs::paint_lines`).
- Virtualization: `DisplayMap` folds/wraps/transforms buffer rows to display rows; layout iterates `visible_range` rows, not the buffer (`references/zed/crates/editor/src/display_map.rs`; `references/zed/crates/editor/src/element.rs`, `visible_range` use).
- Fonts: GPUI text system with font-family runs (the editor's style `text.font()` fallback); shaping is per visible line fragment - see UNKNOWN note above for GPUI internals.
- IME/accessibility: editor input goes through GPUI platform input handlers; neither IME internals nor the AccessKit tree could be verified from this checkout because GPUI sources are absent: UNKNOWN, next files are the pinned gpui crate's `platform.rs`/`text_system.rs` once fetched.

#### Q6 Workspace/FS (Zed)

- Watcher: `fs_watcher` combines a native `notify` watcher and a poll watcher, dispatches path events in batches capped at `MAX_DISPATCH_BATCH_SIZE = 256`, and exposes a `Watcher` stream of `Vec<PathEvent>` with a configurable latency (`references/zed/crates/fs/src/fs_watcher.rs::watch`; `references/zed/crates/fs/src/fs_watcher.rs::MAX_DISPATCH_BATCH_SIZE`).
- File model: `Worktree` runs a background scanner fed by watcher events and scan requests, maintaining `scan_id`/`completed_scan_id` snapshots; the ignore stack (`ignore` crate `Gitignore`) layers global gitignore, per-directory `.gitignore` and repo excludes (`references/zed/crates/worktree/src/worktree.rs::Worktree`; `references/zed/crates/worktree/src/ignore.rs`).
- Search: in-process over scanned buffers - literal search is an Aho-Corasick automaton, regex search uses `fancy_regex`, executed in `smol` tasks yielding cooperatively, with `WaitingForScan` results until the worktree scan completes; no ripgrep subprocess in `project/src/search.rs` (`references/zed/crates/project/src/search.rs::SearchQuery`).
- Config layering: `SettingsStore` merges defaults, extension settings, global (user) settings, per-OS/release-channel variants, profile settings, server settings, then the project stack from shallowest to deepest `.zed/settings.json` (`references/zed/crates/settings/src/settings_store.rs::SettingsStore`).
- Save/conflict: buffers track a saved version in the CRDT history; external changes arrive as operations reconciled by Lamport order rather than a modal conflict - by design for collaboration, at the cost of the fragment machinery (`references/zed/crates/text/src/text.rs::Buffer`).

#### Q7 Performance tactics and traps (Zed)

- Tactics: bitmap-accelerated rope summaries (newline/tab/UTF-16 counts per chunk without scanning text); syntax query windows capped at 16 KiB; 1 ms sync-parse budget with background completion; highlight run caching; visible-only shaping; cooperative yielding in search (`references/zed/crates/rope/src/chunk.rs`; `references/zed/crates/language/src/syntax_map.rs::MAX_BYTES_TO_QUERY`).
- Scale trap: `lsp_store.rs` is 19,182 lines and `editor.rs` 13,437 lines in this checkout - feature gravity concentrates in a few god-files (`wc -l` on those paths).
- Complexity trap: text, network, operation_queue, patch and locator modules exist to make buffers converge across replicas; a single-user IDE pays that cost for no user-visible benefit (`references/zed/crates/text/src/network.rs`; `references/zed/crates/text/src/operation_queue.rs`).
- `unsafe`: minimal in inspected crates - two `SmallVec` unchecked constructions in `locator.rs`, `#[ctor(unsafe)]` in tests (`references/zed/crates/text/src/locator.rs`).

#### Q8 License (Zed)

- SPDX: GPL-3.0-or-later primarily (`references/zed/README.md`: "licensed primarily under GPL-3.0-or-later, with Apache-2.0 components where marked"; `references/zed/LICENSE-GPL`).
- Counted in this checkout: 211 crates declare GPL-3.0-or-later and 20 declare Apache-2.0 in their `Cargo.toml` (`rg '^license' references/zed/crates/*/Cargo.toml | sort | uniq -c`). The exact Apache-2.0 list was not enumerated: UNKNOWN per-crate; next command `rg -l 'Apache-2.0' references/zed/crates/*/Cargo.toml`.
- Reuse rule: GPL crates (rope, text, sum_tree, language, editor, lsp, extension_host as inspected) may be depended on only if the receiving work is GPL-3.0-or-later compatible; otherwise learn the pattern and reimplement. Apache-2.0 crates are copyable with notice once identified.

### 2.4 VS Code - TypeScript reference implementation

Architecture: Electron workbench in TypeScript. The same tree is the spec RSCode ports to Rust, so it is evidence twice: once as a design, once through RSCode's measured deltas. Extension-facing code splits into `src/vs/workbench/api/common/extHost*.ts` (in-host, 120+ files), `src/vs/workbench/api/browser/mainThread*.ts` (workbench side) and `src/vs/workbench/api/node/*` (node services).

| Area | Owns | Key evidence |
|---|---|---|
| Editor core | TextModel, piece tree, tokens, cursor | `references/vscode/src/vs/editor/common/model/textModel.ts` |
| Editor browser | DOM view layers, controllers, EditContext | `references/vscode/src/vs/editor/browser/view/viewLayer.ts` |
| Ext host (common) | `vscode` API implementation inside the host | `references/vscode/src/vs/workbench/api/common/extHost.api.impl.ts` |
| Ext host (node) | Host process entry, disk/search/terminal services | `references/vscode/src/vs/workbench/api/node/extensionHostProcess.ts` |
| Main thread (browser) | Workbench-side RPC endpoints | `references/vscode/src/vs/workbench/api/browser/mainThread*.ts` |
| Platform files/search/config | Watcher API, ripgrep search service, config layers | `references/vscode/src/vs/platform/files/common/watcher.ts` |

#### Q1 Text buffer (VS Code)

- Structure: red-black piece tree. `Piece { bufferIndex, start, end, length, lineFeedCnt }` references a slice of a `StringBuffer { buffer: string, lineStarts }`; buffer 0 is the append-only change buffer, others are read-only original chunks (`references/vscode/src/vs/editor/common/model/pieceTreeTextBuffer/pieceTreeBase.ts::Piece`).
- Chunk size: inserts longer than `AverageBufferSize = 65535` are split into multiple buffers, splitting before a surrogate pair if needed; `lineStarts` are `Uint16Array` when max offset < 65536 else `Uint32Array` (`references/vscode/src/vs/editor/common/model/pieceTreeTextBuffer/pieceTreeBase.ts::AverageBufferSize`).
- Indexing: JS strings are UTF-16; positions are 1-based line and 1-based column in UTF-16 code units throughout the model (`references/vscode/src/vs/editor/common/core/position.ts` via `textModel.ts` imports).
- Construction: `PieceTreeTextBufferBuilder.acceptChunk` streams file chunks, holds back a trailing `\r` or high surrogate between chunks, counts CR/LF/CRLF to pick the majority EOL, detects RTL/unusual terminators, then optionally normalizes EOL (`references/vscode/src/vs/editor/common/model/pieceTreeTextBuffer/pieceTreeTextBufferBuilder.ts::PieceTreeTextBufferBuilder`).
- Edit API: `applyEdits` sorts operations, computes inverse ranges for undo/trim-auto-whitespace, and validates CRLF joins between pieces (`references/vscode/src/vs/editor/common/model/pieceTreeTextBuffer/pieceTreeTextBuffer.ts::PieceTreeTextBuffer::applyEdits`; `pieceTreeBase.ts::validateCRLFWithPrevNode`).
- Undo: `EditStack` pushes `SingleModelEditStackElement`s (before-cursor state included) into the platform `IUndoRedoService` with grouping; `MultiModelEditStackElement` undoes cross-file edits atomically (`references/vscode/src/vs/editor/common/model/editStack.ts::EditStack`).
- Multi-cursor/selection: `Selection extends Range` with LTR/RTL direction, 1-based positions, selections arrays in the view model (`references/vscode/src/vs/editor/common/core/selection.ts::Selection`).
- Search cache: `PieceTreeSearchCache(1)` plus a last-visited-line cache (`references/vscode/src/vs/editor/common/model/pieceTreeTextBuffer/pieceTreeBase.ts::PieceTreeSearchCache`).
- The CRLF-across-pieces validation family (shouldCheckCRLF / validate / fix) is the complexity tax of piece trees with mixed EOLs; RSCode sidesteps it by storing lines (`references/vscode/src/vs/editor/common/model/pieceTreeTextBuffer/pieceTreeBase.ts`, CRLF region).

#### Q2 Incremental parsing (VS Code)

- TextMate tokenization lives in `tokenizationTextModelPart.ts`: lines in view are tokenized synchronously for painting, the rest in the background for at least 1 ms per idle slice (`_backgroundTokenizeForAtLeast1ms`), invalidating end-state ranges after edits (`references/vscode/src/vs/editor/common/model/tokens/tokenizationTextModelPart.ts`).
- Tree-sitter backend (experimental) lives under `model/tokens/treeSitter/`: `treeSitterTree.ts` (incremental tree), `tokenStore.ts` (2-3 tree; `ListNode` appends throw beyond 3 children), `treeSitterTokenizationImpl.ts` (815 lines), `treeSitterSyntaxTokenBackend.ts` (`references/vscode/src/vs/editor/common/model/tokens/treeSitter/tokenStore.ts::ListNode`).
- Injections: this checkout's `treeSitterTokenizationImpl.ts` contains an injection-capture path (`_getInjectionCaptures` consulting `getInjection(node.startIndex, languageId)`), i.e. newer than the 1.148 state RSCode documents (which returned empty); treat injection support here as present-but-experimental, not stable (`references/vscode/src/vs/editor/common/model/tokens/treeSitter/treeSitterTokenizationImpl.ts`).
- Threading (upstream TS): parsing/tokenizing runs on the renderer thread in time slices - RSCode measured and moved this off-thread, reporting upstream's 50 ms slices (`references/rscode/port/notes.md`, "Tree-sitter in the app"). The TS-side slicing constant itself was not re-read in this pass: UNKNOWN value, mechanism verified via the port's notes.
- Highlight caching: per-line token states are the cache; `tokenizeIfCheap` style shortcuts exist upstream because far-line tokenization on demand is the classic stall (RSCode: 5.3 s to 13 ms after adopting it) (`references/rscode/docs/editor.md`, "Tokens and colors").

#### Q3 LSP (VS Code)

- Core has no LSP client. Language features are provider registries; each built-in language extension (html/css/json/markdown/php/TS) bundles the external `vscode-languageclient` library and spawns its server (`references/vscode/extensions/html-language-features/client/src/node/htmlClientMain.ts`; `references/vscode/extensions/css-language-features/client/src/cssClient.ts`).
- Transport/correlation/cancellation therefore live in that external library: UNKNOWN in this checkout (not vendored under `src/`); next files are the `vscode-languageclient` sources in an installed extension's `node_modules` or its upstream repo. The core-side cancellation primitive extensions adapt to is `CancellationToken`/`CancellationTokenSource` in `src/vs/base/common/cancellation.ts`, with `fromAbortSignal`/ `toAbortSignal` adapters at native boundaries.
- Document sync/diagnostics debounce: likewise in the languageclient library (sync kind negotiated per server, diagnostics via `PublishDiagnostics`): UNKNOWN here for the same reason; RSCode's absence of a native client (section 2.1) is the practical consequence.
- Multi-server: each extension's client(s) own their servers; the core merges providers per feature (completion/hover/etc. registries in `extHostLanguageFeatures.ts`) (`references/vscode/src/vs/workbench/api/common/extHostLanguageFeatures.ts`).

#### Q4 Extensions (VS Code)

- Process model: `ExtensionHostKind::{LocalProcess, LocalWebWorker, Remote}`; local process hosts run in Electron utility processes, web-worker hosts in workers, remote hosts in the remote server (`references/vscode/src/vs/workbench/services/extensions/common/extensionHostKind.ts`).
- Managers/affinity: `ExtensionHostManager` per kind; a running-location tracker computes affinities and can spread extensions across multiple hosts of a kind, weighted by activation kind (`ActivationKind::{Immediate, Normal}`, eager `*` avoided) (`references/vscode/src/vs/workbench/services/extensions/common/extensionRunningLocationTracker.ts`; `references/vscode/src/vs/workbench/services/extensions/common/extensions.ts::ActivationKind`).
- RPC boundary: `extHost.protocol.ts` shapes between 120+ `extHost*` services and matching `mainThread*` classes via `IExtensionHostProxy` (`$activateByEvent` etc.) (`references/vscode/src/vs/workbench/api/common/extHost.protocol.ts`; `references/vscode/src/vs/workbench/services/extensions/common/extensionHostProxy.ts`).
- API surface: the `vscode` API implemented in `extHost.api.impl.ts` over those services; proposed APIs gated by `enableProposedApi` (`references/vscode/src/vs/workbench/api/common/extHost.api.impl.ts`; `references/vscode/src/vs/workbench/services/extensions/common/extensionsRegistry.ts`).
- Startup/failure: hosts start lazily per kind, a crash loses its extensions until restart, responsiveness is monitored (`IResponsiveStateChangeEvent`); RSCode measured the same JS host at about 75 MiB footprint on Bun vs 113 MiB for upstream VS Code in its bench table (`references/rscode/docs/performance.md`).
- Reach: local-process extensions have full Node.js access; web-worker extensions are sandboxed to the API surface. Workspace trust gates activation for untrusted folders (policy in the workbench, not re-verified file-by-file here).

#### Q5 Rendering (VS Code)

- Pipeline: DOM. `ViewLayerRenderer` renders visible lines into an HTML string (`StringBuilder`, TrustedTypes policy) assigned to line divs; `renderLine` returning null means "HTML untouched" - that is the damage strategy (`references/vscode/src/vs/editor/browser/view/viewLayer.ts::ViewLayerRenderer`).
- Virtualization: only `ViewportData` lines exist as DOM; a fallback renders all lines as one huge div when line count explodes (`references/vscode/src/vs/editor/browser/view/viewLayer.ts`, huge-node path).
- Text/fonts: browser text layout (CSS, canvas measurement in parts); glyph shaping is the browser's, which is the single biggest perf subsidy VS Code gets and a native port must replace.
- IME: `controller/editContext/` implements the native EditContext API path with a textarea fallback (`references/vscode/src/vs/editor/browser/controller/editContext/`; exact fallback precedence not read: partial).
- Accessibility: the editor exposes aria attributes and a screen-reader mode in the browser layer; file-level detail not mined in this pass: UNKNOWN, next files `src/vs/editor/browser/widget/` aria surfaces and `src/vs/platform/accessibility/`.

#### Q6 Workspace/FS (VS Code)

- Watcher: `platform/files/common/watcher.ts` fronts the native `@parcel/watcher` client (`nodejsWatcherLib.ts` cited by RSCode), with an event coalescer; RSCode ports the same 75 ms handler delay (`references/vscode/src/vs/platform/files/common/watcher.ts`; `references/rscode/docs/files-and-search.md`, watcher).
- Search: node-side ripgrep service spawns one ripgrep per folder (`spawnRipgrepCmd`), streams matches, retries without symlink following after `MAX_RIPGREP_SYMLINK_LOOPS`, and runs a second `--no-ignore` pass for `!`-exclude exceptions - the design RSCode copied (`references/vscode/src/vs/workbench/services/search/node/fileSearch.ts`; `references/vscode/src/vs/workbench/services/search/node/ripgrepTextSearchEngine.ts`).
- Config layering: `ConfigurationModels` merges default, application, user, workspace, layout, memory (and folder/remote scopes) in that order (`references/vscode/src/vs/platform/configuration/common/configurationModels.ts`).
- Save/conflict: working-copy backups (hot exit) and file-service mtime checks in `textFileService`; RSCode mirrors both (`references/rscode/ARCHITECTURE.md`, "State and persistence"). Exact conflict-dialog policy not re-read here: partial.

#### Q7 Performance tactics and traps (VS Code)

- Tactics worth stealing as patterns: 1 ms background tokenization slices; cheap-tokenization shortcuts for far lines; piece-tree append-only change buffer (edits never rewrite the original text); EOL normalization at load so the hot path has one line ending; search-result streaming with early limit enforcement (`references/vscode/src/vs/editor/common/model/tokens/tokenizationTextModelPart.ts::_backgroundTokenizeForAtLeast1ms`).
- Traps (measured by RSCode against it): window 1.10 s, ready 12.57 s, peak footprint 1153 MiB, RSS at 90 s 1375 MiB in the port's bench; GC pauses and DOM churn are structural, and its tree-sitter backend still parses on the renderer thread (`references/rscode/docs/performance.md`, budgets table; `references/rscode/port/notes.md`, "Tree-sitter in the app").
- The token store's append-leaf-by-leaf lists of two cost 79,032 KiB heap on a 52,193-line file; RSCode's bottom-up lists of three cost 22,721 KiB - a concrete pattern win (`references/rscode/port/notes.md`, "Tree-sitter core").

#### Q8 License (VS Code)

- SPDX: MIT for Code-OSS (`references/vscode/LICENSE.txt`, "Code - OSS" in `references/vscode/README.md`).
- The branded product binary is under Microsoft's separate product license (README) - code reuse is MIT, assets/branding are not.
- Third-party notices live in `ThirdPartyNotices.txt`/`cglicenses.json`; check before vendoring any single file's dependencies.

### 2.5 ast-grep - structural search/rewrite library and CLI

Architecture: a Rust library + CLI. `crates/core` is encoding-agnostic (parsing, matching, replacing over tree-sitter), `crates/language` adds ~30 grammars with per-language pattern quirks, `crates/config` compiles YAML rules to matchers, `crates/cli` walks and prints, `crates/lsp` is a small tower-lsp server, `crates/dynamic` loads custom languages (`references/ast-grep/crates/core/src/lib.rs`; `references/ast-grep/crates/language/src/lib.rs`).

| Crate | Owns | Key evidence |
|---|---|---|
| `core` | `Doc`/`Content` traits, `Matcher`, `Pattern`, replacer | `references/ast-grep/crates/core/src/source.rs::Doc` |
| `language` | `SupportLang` registry, expando/preprocess per language | `references/ast-grep/crates/language/src/registry.rs::with_languages` |
| `config` | YAML rules, combined suppression comments, fixer/deletion | `references/ast-grep/crates/config/src/rule_config.rs` |
| `cli` | Parallel walk, `run`/`scan`/`verify`, printing | `references/ast-grep/crates/cli/src/scan.rs` |
| `lsp` | Diagnostics/code actions over tower-lsp (790 lines) | `references/ast-grep/crates/lsp/src/lib.rs` |
| `dynamic` | Custom grammar loading | `references/ast-grep/crates/dynamic/src/lib.rs` |

#### Q1 Text buffer (ast-grep)

- There is no editor buffer: `StrDoc` owns the source string plus its parsed tree; `Doc`/`Content` abstract utf8 (CLI), utf16 (napi) and `Vec<char>` (wasm) encodings, which changes node ranges/positions per encoding (`references/ast-grep/crates/core/src/source.rs`, module docs).
- Tree-sitter edits are `Edit<S> { position, deleted_length, inserted_text }`; rewrites splice the source text and re-generate (`references/ast-grep/crates/core/src/source.rs::Edit`; `references/ast-grep/crates/core/src/replacer.rs`).
- Undo/multi-cursor/selection: not applicable (no editor). Positions are `Position { line, column }` from tree-sitter points (`references/ast-grep/crates/core/src/node.rs::Position`).

#### Q2 Incremental parsing (ast-grep)

- Each language is a tree-sitter grammar behind a cargo feature; `LanguageExt::get_ts_language()` supplies it, and the `Language` trait adds `pre_process_pattern`, `meta_var_char`, `expando_char`, `kind_to_id`, `field_to_id`, `build_pattern` (`references/ast-grep/crates/core/src/language.rs::Language`; `references/ast-grep/crates/language/src/lib.rs`, module docs).
- The expando trick: languages whose identifiers reject `$` get a substitute rune (e.g. `µ`, `𐀀`, `_`) translated at pattern-parse time; the registry table records parser, aliases, extensions and expando per language (`references/ast-grep/crates/language/src/registry.rs`).
- Matching: patterns are parsed as code in the target language, then matched structurally; `Matcher::potential_kinds()` returns a `BitSet` of possible node kinds so DFS prunes whole subtrees (`references/ast-grep/crates/core/src/matcher.rs::Matcher`).
- Meta-variables `$VAR` (single node), `$$VAR` (multiple), `$$$VAR` (spread, can match empty) bind in a `MetaVarEnv`; ops (`either`, `has`, `inside`, `not`...) compose matchers (`references/ast-grep/crates/core/src/meta_var.rs`; `references/ast-grep/crates/core/src/ops.rs`).
- Embedded/injection languages are whatever the grammar produces (e.g. HTML/JSX handling is grammar-level, with a custom `Html` language impl) - there is no editor-style injection layer (`references/ast-grep/crates/language/src/registry.rs`, Html record).
- Incremental reparse: edits go through tree-sitter `InputEdit` plumbing in `tree_sitter/mod.rs`; per-file cost is one full parse, acceptable for batch search, not an editor highlight strategy: highlight/invalidation questions are N/A without a viewport.

#### Q3 LSP (ast-grep)

- ast-grep is an LSP *server*, not a client: `tower-lsp-server` `LanguageServer` impl (790-line `lib.rs`) with initialize/diagnostics (`references/ast-grep/crates/lsp/src/lib.rs:80`).
- The CLI test for it is marked `#[ignore = "test lsp later"]`, i.e. the LSP surface is immature relative to the CLI (`references/ast-grep/crates/cli/src/lsp.rs`).
- As an LSP client consumer it is N/A; document sync is the host editor's problem, server side it re-parses on open/change through the same `Doc` path (sync details in `crates/lsp/src/lib.rs` were only skimmed: partial).

#### Q4 Extensions (ast-grep)

- Extension model = data, not code: YAML rule files compiled by `crates/config` into matcher combinators, project config via `sgconfig.yml`-style files, custom languages via `crates/dynamic` (`references/ast-grep/crates/config/src/rule_config.rs`; `references/ast-grep/crates/dynamic/src/custom_lang.rs`).
- Rules can carry `ignores` globs and `ast-grep-ignore` suppression comments (per-rule or blanket), enforced in `combined.rs` (`references/ast-grep/crates/config/src/combined.rs::parse_suppression_set`).
- Failure isolation is trivially strong (pure functions over text); a bad rule fails validation, including unknown-key rejection with did-you-mean errors (`references/ast-grep/crates/config/src/rule_config.rs`, unknown-field test).

#### Q5 Rendering (ast-grep)

- N/A for an editor: output is CLI text/diffs via `crates/cli/src/print` and JSON serialization of matches; there is no element/text pipeline, font handling, IME or accessibility tree to mine (`references/ast-grep/crates/cli/src/print/`).

#### Q6 Workspace/FS (ast-grep)

- Walking: `ignore::WalkParallel` respecting gitignore conventions, driven from `run.rs`/`scan.rs`; rule files select files by glob (`references/ast-grep/crates/cli/src/scan.rs`; `references/ast-grep/crates/cli/src/run.rs`).
- Search semantics: structural patterns and YAML rules replace ripgrep for code-aware queries; plain text/regex kinds exist as `KindMatcher`/`RegexMatcher` fallbacks (`references/ast-grep/crates/core/src/matcher.rs`, module docs).
- Config layering is CLI flags + config files + inline comments; no watcher, no save/conflict model (read-only batch tool).

#### Q7 Performance tactics and traps (ast-grep)

- Tactics: `potential_kinds` BitSet pruning before node matching; pattern trees parsed once per query; parallel walk with `available_parallelism` workers in `verify` (`parallel_collect`); feature-gated grammars so unused parsers cost no binary size (`references/ast-grep/crates/core/src/matcher.rs::Matcher::potential_kinds`; `references/ast-grep/crates/cli/src/verify.rs::parallel_collect`).
- Traps: pattern semantics inherit grammar bugs (its own tests cite upstream tree-sitter issue #1057 for Rust string parsing); expando translation is per-language folklore that must be maintained; whole-file parse per file does not transfer to per-keystroke editor highlighting; the LSP server is explicitly untested (`references/ast-grep/crates/language/src/rust.rs::test_issue_1057`; `references/ast-grep/crates/cli/src/lsp.rs`).

#### Q8 License (ast-grep)

- SPDX: MIT (`references/ast-grep/LICENSE`).
- `ast-grep-core` and `ast-grep-language` are published as library crates (the crate docs present library use as a first-class path), so depending on them is the intended reuse (`references/ast-grep/crates/core/src/lib.rs`, module docs).
- Grammar crates (`tree-sitter-*`) carry their own licenses upstream; check per grammar before shipping a selected subset.

## 3. Cross-project comparison matrix

| Question | RSCode | Lapce | Zed | VS Code | ast-grep |
|---|---|---|---|---|---|
| Q1 buffer | `Vec<String>` lines; char cols; Rc shared | xi-rope + Floem buffer (external) | Rope sum-tree 128 B chunks + CRDT fragments | Piece tree RB over change/original buffers | Source string + tree (`StrDoc`) |
| Q1 indices | line+char; UTF-16 at host edge | bytes; UTF-16 adapter for LSP | bytes primary, UTF-16 via bitmaps | 1-based line, UTF-16 col | tree-sitter points by encoding |
| Q1 undo | One service, cursor state per element, files share it | In floem-editor-core (UNKNOWN) | UndoMap counts; visibility flips; 300 ms grouping | EditStack into platform undo service | N/A |
| Q2 parse | Wasm grammars, bg, latest-wins, 1000-line chunks | Native grammars via libloading, sync layers | SyntaxMap sum-tree, invalidated ranges, 16 KiB query cap | TextMate 1 ms slices; TS backend experimental | Native grammars, batch full parse |
| Q2 injections | None (upstream 1.148) | InjectionLanguageMarker layers | Combined/host groups, pending-unknown reparse | Path present, experimental | Grammar-level only |
| Q3 LSP client | None; JS extensions own servers | Proxy PSP + LspClient stdio | `lsp` crate stdio, LspStore router | None in core; languageclient in extensions | Is a server (tower-lsp) |
| Q3 sync | Ordered queue; UTF-16 at edge | FULL/INCREMENTAL negotiated | FULL/INCREMENTAL per server capability | In languageclient lib (UNKNOWN) | Host editor's problem |
| Q3 cancel | Drop receiver cancels in host | PSP id maps (mechanism partial) | Task-drop sends `$/cancelRequest` | CancellationToken primitives | N/A |
| Q4 extensions | Full-trust JS, Bun process/window | WASI volts + spawned PSP plugins | Wasm components, capability grants | Full-trust JS process or web worker | YAML rules (data) |
| Q4 isolation | Process; restart must name disposals | Thread per volt; unwrap panics | Host survives bad extension | Process/worker per kind | Pure functions |
| Q5 rendering | GPUI retained parts, notify-smallest | Floem signals, delta invalidation | GPUI element, visible shaping | DOM innerHTML per visible line | CLI print only |
| Q5 IME/a11y | GPUI input handler; AccessKit id+role gate | Floem (UNKNOWN here) | GPUI external (UNKNOWN here) | EditContext + textarea fallback | N/A |
| Q6 watcher | notify, 75 ms batch, coalesce, restart<=5 | notify RecommendedWatcher, tokens | notify + poll, batch<=256 | parcel watcher + coalescer | None (batch walk) |
| Q6 search | ripgrep subprocess/search | grep-searcher in proxy thread | In-process Aho-Corasick/fancy-regex | ripgrep subprocess/search | Structural patterns, parallel walk |
| Q7 signature perf | Budgets+gates, <16 ms type p95, <8 ms scroll | Proxy split; delta updates | Bitmap summaries, parse budgets | 1 ms tokenize slices (pattern) | potential_kinds pruning |
| Q8 license | Apache-2.0 | Apache-2.0 (+ MPL-derived syntax) | GPL-3.0-or-later (20 Apache crates) | MIT (Code-OSS) | MIT |

Key cells with their primary evidence: buffer structures (`references/rscode/native/crates/app/src/editor.rs::TextDocument`, `references/zed/crates/rope/src/chunk.rs::Chunk`, `references/vscode/src/vs/editor/common/model/pieceTreeTextBuffer/pieceTreeBase.ts::PieceTreeBase`, `references/ast-grep/crates/core/src/source.rs::Doc`); parse budgets (`references/zed/crates/language/src/syntax_map.rs::MAX_BYTES_TO_QUERY`, `references/rscode/native/crates/treesitter/src/tokens.rs::CHUNK_SIZE_LINES`); extension models (`references/zed/crates/extension_host/src/capability_granter.rs`, `references/lapce/lapce-proxy/src/plugin/wasi.rs::start_volt`, `references/rscode/docs/extension-host.md`); licenses (`references/zed/README.md`, `references/lapce/LICENSE`, `references/vscode/LICENSE.txt`, `references/ast-grep/LICENSE`, `references/rscode/LICENSE.txt`).

## 4. Borrow list, ranked by value/effort

Type key: **library** = depend on the crate; **pattern** = reimplement the design in our own code; **inspiration** = idea only.

| # | Borrow | Type | Value / effort | Source | License gate |
|---|---|---|---|---|---|
| 1 | Background latest-wins parse loop with versioned immutable trees and viewport-first 1000-line chunks | pattern | Very high / medium | RSCode `treesitter` crate + app backend (`references/rscode/docs/tree-sitter.md`) | Apache-2.0 code may be copied; design is free either way |
| 2 | Rope chunk bitmaps (chars/UTF-16/newline/tab in u128) over a sum-tree of ~128 B chunks | pattern | Very high / medium | Zed `rope` (`references/zed/crates/rope/src/chunk.rs`) | GPL-3.0-or-later: reimplement, do not copy |
| 3 | SyntaxMap invalidated-range reparse with injection groups and unknown-injection reparse trigger | pattern | High / medium | Zed `language` (`references/zed/crates/language/src/syntax_map.rs`) | GPL pattern-only |
| 4 | Capability granter: manifest declares, settings grant, per-call check (`process:exec`, download, npm) | pattern | High / low | Zed `extension_host` (`references/zed/crates/extension_host/src/capability_granter.rs`) | GPL pattern; small enough to rewrite |
| 5 | `ast-grep-core` Matcher trait + `potential_kinds` pruning + `Doc` encoding abstraction for structural search | library | High / low | `references/ast-grep/crates/core/src/matcher.rs` | MIT: depend directly |
| 6 | Per-language expando-char registry for `$`-unsafe grammars | pattern | High / low | `references/ast-grep/crates/language/src/registry.rs` | MIT (copyable) |
| 7 | Retained-view notify discipline + render-count gates + paint-measure trap (`redraw_after_frame`) | pattern | High / low | RSCode `part_view` (`references/rscode/docs/workbench.md`) | Apache-2.0 |
| 8 | Whole-app budget gates (window/ready/memory/idle) run outside the process, plus in-test frame gates | pattern | High / low | RSCode `docs/performance.md`, `port/budgets.json`, `port/tools/bench` | Apache-2.0 |
| 9 | Anchors: stable (timestamp, offset, bias) positions surviving edits, simplified to single-user (no replica surgery) | pattern | Medium-high / medium | Zed `text` (`references/zed/crates/text/src/anchor.rs`) | GPL pattern-only |
| 10 | Piece-tree builder habits: majority-EOL pick, trailing-CR/surrogate holdback, EOL normalization at load | pattern | Medium / low | VS Code builder (`references/vscode/src/vs/editor/common/model/pieceTreeTextBuffer/pieceTreeTextBufferBuilder.ts`) | MIT copyable |
| 11 | 1 ms background tokenization slices + `tokenizeIfCheap` far-line shortcuts | pattern | Medium / low | VS Code `tokenizationTextModelPart.ts`; RSCode editor docs | MIT / Apache-2.0 |
| 12 | Watcher discipline: fixed batch window, coalescing table, suspend-and-restart with cap, callback only sends | pattern | Medium / medium | RSCode `files/watcher.rs`; VS Code `platform/files/common/watcher.ts` | Apache-2.0 / MIT |
| 13 | Ordered single-queue host sync (open/edit before dependent replies) and char<->UTF-16 conversion at exactly one boundary | pattern | Medium / low | RSCode `host_sync.rs` (`references/rscode/docs/extension-host.md`) | Apache-2.0 |
| 14 | LSP stdio client skeleton: AtomicI32 ids, drop-cancels-request, 5 s shutdown bound, FULL/INCREMENTAL switch | pattern | Medium / medium | Zed `lsp` crate (`references/zed/crates/lsp/src/lsp.rs`) | GPL pattern-only |
| 15 | Token store as bottom-up filled 2-3 tree (lists of 3, inline children) vs append-built lists of 2 | pattern | Medium / medium | RSCode `treesitter/token_store.rs` notes (`references/rscode/port/notes.md`, "Tree-sitter core") | Apache-2.0 |
| 16 | App/proxy process split for disk+search+LSP off the UI thread, with `RequestId` maps | inspiration | Medium / high | Lapce `lapce-proxy`/`lapce-rpc` | Apache-2.0 (mind MPL files) |
| 17 | 300 ms transaction grouping for undo; undo-as-counts for selective undo | inspiration | Medium / medium | Zed `text` History | GPL idea only; only adopt counts if selective undo is a product requirement |
| 18 | `xi-rope` crate as a ready-made rope if Floem editor core is not adopted | library | Medium / low | Lapce deps (`references/lapce/Cargo.toml`) | License not in this clone: verify before depending |
| 19 | Extension-host affinity spreading across hosts (weighted by activation kind) | inspiration | Low-medium / high | VS Code `extensionRunningLocationTracker.ts` | MIT idea; complexity only pays with many extensions |
| 20 | YAML structural rules with suppression comments as a "search like code" feature | library+pattern | Medium / medium | ast-grep `config` crate | MIT: depend on `ast-grep-config` |

Explicitly not borrowed: Zed's CRDT fragment/network stack (collaboration cost without collaboration), Lapce's ambient-authority WASI defaults, VS Code's DOM rendering and renderer-thread parsing, RSCode's Bun extension host unless VS Code-extension compatibility is a product goal.

## 5. Anti-patterns and failure stories

- Whole-workbench notify: an inlay-hint answer calling `cx.notify()` on the Workbench redrew every part on 78 of 87 scroll frames; fixed by notifying the editor part view only (`references/rscode/port/notes.md`, "Benchmarks" - scroll frame costs in the GUI).
- Per-row regex compilation: 14 regexes compiled per settings row made scroll frames 37 ms; compiling once cut it to 3.3 ms median (`references/rscode/docs/performance.md`, "Rules for hot paths").
- Disk reads in `key_context`: listing/stat-ing Explorer folders on every key-context evaluation cost 36 ms/frame; mtime-cached listings and keeping `config.*` keys until a layer changes fixed it (`references/rscode/port/notes.md`, "Benchmarks").
- Layout of invisible rows: taffy laid out all 801 Explorer rows (190 ms/frame in one measurement) until only visible rows were built (`references/rscode/docs/workbench.md`, "Lists").
- Retained-mode stale frames: values measured during paint (editor part size, color-picker width, quick-input scroll) did not redraw the cached view when they changed; four separate incidents, one `redraw_after_frame` escape hatch (`references/rscode/port/notes.md`, "GPUI on gpui-fast").
- Parser-per-tree cost: each tree-sitter wasm store is about 1.4 MB; pools (Zed's `with_parser`, RSCode's `take_parser`, max 4 idle) exist because naive per-document parsers multiply memory (`references/rscode/docs/tree-sitter.md`, "Parsers and the engine").
- Whole-document retokenization: upstream VS Code grows changed nodes to the root for top-level edits, retokenizing the entire file on every other keystroke at a line start in large INI files; clipping to touched top-level children fixes cost but risks stale sibling captures - RSCode documents the boundary condition precisely (`references/rscode/docs/tree-sitter.md`, "From edits to changed ranges").
- Mark-for-refresh walks: VS Code's token store writes `None` on every leaf of a changed range on the renderer thread (6.08 ms accept for a class-body change); RSCode keeps a side list instead (2.52 ms, then 0.205 ms after freeing replaced trees off-thread) (`references/rscode/port/notes.md`, "Tree-sitter core", "Tree-sitter in the app").
- Blocking-path deadlock shape: on RSCode's blocking host-response path the session thread waits for the main thread; a handler that waits for the host deadlocks by construction - save is the documented exception using a pumping variant (`references/rscode/docs/extension-host.md`, "Host calls the port answers").
- Restart leakage: registrations a feature forgets to dispose survive an extension-host restart silently; the stop path must name every cleared registry (`references/rscode/docs/extension-host.md`).
- Untested LSP surface: ast-grep's own LSP test is `#[ignore = "test lsp later"]` - shipping an editor feature on it without tests repeats that gap (`references/ast-grep/crates/cli/src/lsp.rs`).
- Ambient-authority plugins: Lapce volts inherit the process environment, get their folder preopened, and may HTTP to any host; Zed's manifest+grant double-check is the corrective pattern (`references/lapce/lapce-proxy/src/plugin/wasi.rs::start_volt`; `references/zed/crates/extension_host/src/capability_granter.rs`).
- Panic-as-load-error: Lapce volt instantiation `.unwrap()`s on its pump thread; Zed delays version reporting until wasm bytes fully parse specifically to convert a wasmtime panic into an error (`references/lapce/lapce-proxy/src/plugin/wasi.rs::start_volt`; `references/zed/crates/extension_host/src/wasm_host.rs::parse_wasm_extension_version`).
- CRLF piece joins: VS Code's piece tree carries a whole validate/fix family for CR/LF split across pieces; line-store designs (RSCode) do not pay it, rope designs normalize `\n` internally and convert at the edges (Zed `LineEnding`, Lapce `rope_text_pos`) - pick one strategy deliberately (`references/vscode/src/vs/editor/common/model/pieceTreeTextBuffer/pieceTreeBase.ts`, CRLF region).
- God-files: Zed's `lsp_store.rs` (19,182 lines) and `editor.rs` (13,437 lines) show routing/editor logic accreting into unreviewable units; RSCode's contrary rule (one `Workbench` entity, one file per feature as `impl` blocks, models separate from views) is the counter-pattern (`references/rscode/docs/workbench.md`).
- Dirty-vs-disk silence: Lapce reloads on external change only when pristine and otherwise keeps local text with no merge/conflict surface found; a small IDE should surface this state explicitly (`references/lapce/lapce-app/src/doc.rs::handle_file_changed`).

## 6. Appendix - exact file path index

Every claim above cites its file inline. This index groups the same paths by project for re-verification.

### RSCode (`references/rscode/`)

- Architecture/process/startup: `ARCHITECTURE.md`.
- Budgets, hot-path rules, tokenization bench: `docs/performance.md`; `port/budgets.json`; `port/results/benchmark.md`; `port/notes.md` ("Benchmarks", "Scheduling differences", "GPUI on gpui-fast", "Tree-sitter core", "Tree-sitter in the app").
- Editor model/edits/undo: `native/crates/app/src/editor.rs` (`TextDocument`, `TextModel`, `OpenEditor`), `native/crates/app/src/editor/edit.rs` (`execute_edits`), `native/crates/app/src/editor/edit_stack.rs`, `native/crates/app/src/undo_redo.rs`, `docs/editor.md`.
- Tree-sitter: `native/crates/treesitter/src/tree.rs`, `native/crates/treesitter/src/tokens.rs` (`CHUNK_SIZE_LINES = 1000`), `native/crates/treesitter/src/token_store.rs`, `native/crates/treesitter/src/engine.rs`, `docs/tree-sitter.md`, `native/crates/app/src/syntax/tree_sitter.rs`, `native/crates/app/src/languages/grammars.rs`.
- Extension host: `docs/extension-host.md`, `docs/extensions.md`, `native/crates/exthost/src/lib.rs` (`ExtensionHost`, `Runtime`), `native/crates/exthost/src/session.rs` (`Session`, `ForwardedRequest`), `native/crates/exthost/src/frame.rs`, `native/crates/exthost/src/rpc.rs`, `native/crates/exthost/src/proxy_ids.rs`, `native/crates/app/src/host_sync.rs` (`HostSync`, `call_cancellable`), `native/crates/app/src/main_thread_commands.rs` (`route`), `native/crates/app/src/main_thread.rs` (`WorkbenchMainThread`), `port/patches/`.
- Files/search/watcher: `docs/files-and-search.md`, `native/crates/files/src/lib.rs` (`FileSystem`, `FileError`), `native/crates/files/src/watcher.rs` (`Watcher`), `native/crates/files/src/operations.rs`, `native/crates/search/src/ripgrep.rs` (`run`, `Cancellation`), `native/crates/search/src/query.rs`.
- Rendering/workbench/a11y: `docs/workbench.md`, `docs/accessibility.md`, `native/crates/app/src/workbench.rs` (`Workbench`), `native/crates/app/src/workbench/part_view.rs` (`PartView`, `redraw_after_frame`), `native/crates/app/src/workbench/editor_view.rs`, `native/crates/app/src/workbench/text_input.rs`, `native/vendor/gpui-fast/`, `native/vendor/README.md`.
- Safety/perf gates: `docs/memory-safety.md`, `docs/README.md` (libraries table), `native/Cargo.toml`.
- License: `LICENSE.txt`.

### Lapce (`references/lapce/`)

- Workspace/deps: `Cargo.toml` (workspace members, `lapce-xi-rope 0.4`, floem rev `9721065...`), `Cargo.lock`.
- Core/syntax: `lapce-core/src/lib.rs` (floem-editor-core re-export), `lapce-core/src/syntax/mod.rs` (`Syntax`, `SyntaxLayers`, `LanguageLayer::parse`), `lapce-core/src/syntax/edit.rs` (`SyntaxEdit`), `lapce-core/src/syntax/highlight.rs`, `lapce-core/src/syntax/util.rs` (`RopeProvider`), `lapce-core/src/language.rs` (`load_grammar`, `SyntaxProperties`), `lapce-core/src/encoding.rs`, `lapce-core/Cargo.toml` (`libloading`).
- App/doc: `lapce-app/src/doc.rs` (`Doc::apply_deltas`, `handle_file_changed`, `check_auto_save`), `lapce-app/src/history.rs`, `lapce-app/src/global_search.rs`, `lapce-app/src/config.rs`.
- Proxy: `lapce-proxy/src/dispatch.rs` (`search_in_path`, `handle_fs_events`), `lapce-proxy/src/watcher.rs` (`FileWatcher`), `lapce-proxy/src/buffer.rs` (`save`).
- Plugins/LSP: `lapce-proxy/src/plugin/psp.rs` (`server_pending`, sync kind), `lapce-proxy/src/plugin/lsp.rs` (`LspClient`), `lapce-proxy/src/plugin/wasi.rs` (`start_volt`, `load_all_volts`), `lapce-proxy/src/plugin/dap.rs`, `lapce-rpc/src/plugin.rs` (`VoltMetadata`), `lapce-rpc/src/core.rs`, `lapce-rpc/src/stdio.rs`, `lapce-rpc/src/parse.rs` (`RequestId = u64`).
- License: `LICENSE`, `Cargo.toml` (`workspace.package.license`), Helix/MPL headers in `lapce-core/src/syntax/mod.rs` and `lapce-core/src/syntax/highlight.rs`.

### Zed (`references/zed/`)

- Rope: `crates/rope/src/chunk.rs` (`Chunk`, `MAX_BASE`, `MIN_BASE`), `crates/rope/src/rope.rs` (`Rope::replace`, `append`, clipping), `crates/rope/src/point.rs`, `crates/rope/src/point_utf16.rs`, `crates/rope/src/offset_utf16.rs`, `crates/rope/Cargo.toml`.
- Text: `crates/text/src/text.rs` (`Buffer`, `BufferSnapshot`, `History`, `MAX_INSERTION_LEN`), `crates/text/src/selection.rs`, `crates/text/src/anchor.rs`, `crates/text/src/undo_map.rs`, `crates/text/src/locator.rs`, `crates/text/src/network.rs`, `crates/text/src/operation_queue.rs`, `crates/text/src/patch.rs`.
- Language/syntax: `crates/language/src/syntax_map.rs` (`SyntaxMap`, `MAX_BYTES_TO_QUERY`, `get_injections`, `parse_text`), `crates/language/src/buffer.rs` (`MAX_ROWS_IN_A_CHUNK`, `get_highlights`, `reparse`), `crates/language/src/language.rs` (`Language`, `with_parser`, `LanguageServerName`), `crates/language/src/diagnostic_set.rs`, `crates/language_core/src/highlight_cache.rs` (via imports).
- Editor: `crates/editor/src/editor.rs`, `crates/editor/src/element.rs` (`shape_line` sites, `paint_lines`), `crates/editor/src/display_map.rs`, `crates/editor/src/selection.rs`, `crates/editor/src/selections_collection.rs`.
- LSP/project: `crates/lsp/src/lsp.rs` (`LanguageServer`, `SERVER_SHUTDOWN_TIMEOUT`, `request_internal`), `crates/project/src/lsp_store.rs` (`text_document_sync_kind_for_buffer`), `crates/project/src/project_settings.rs` (`LspPullDiagnosticsSettings`), `crates/project/src/search.rs` (`SearchQuery`).
- Extensions: `crates/extension_host/src/wasm_host.rs` (`WasmHost`, `WasmExtension`, engine/store, preopened dirs), `crates/extension_host/src/capability_granter.rs` (`CapabilityGranter`), `crates/extension_host/src/extension_host.rs`, `crates/extension_api/src/extension_api.rs` (`Extension` trait).
- Workspace: `crates/worktree/src/worktree.rs` (`Worktree`, background scanner), `crates/worktree/src/ignore.rs`, `crates/fs/src/fs.rs`, `crates/fs/src/fs_watcher.rs` (`watch`, `MAX_DISPATCH_BATCH_SIZE`), `crates/fs/src/fs_watcher/diagnostics.rs`.
- Settings: `crates/settings/src/settings_store.rs` (`SettingsStore` merge order).
- License: `LICENSE-APACHE`, `LICENSE-GPL`, `README.md` (license paragraph), per-crate `Cargo.toml` `license` fields.

### VS Code (`references/vscode/`)

- Buffer: `src/vs/editor/common/model/pieceTreeTextBuffer/pieceTreeBase.ts` (`PieceTreeBase`, `Piece`, `StringBuffer`, `AverageBufferSize = 65535`, CRLF validation), `.../pieceTreeTextBuffer.ts` (`applyEdits`), `.../pieceTreeTextBufferBuilder.ts` (`acceptChunk`, EOL majority), `.../rbTreeBase.ts`, `src/vs/editor/common/model/textModel.ts`, `src/vs/editor/common/model/editStack.ts` (`EditStack`), `src/vs/editor/common/core/selection.ts` (`Selection`).
- Tokens/parsing: `src/vs/editor/common/model/tokens/tokenizationTextModelPart.ts` (`_backgroundTokenizeForAtLeast1ms`), `src/vs/editor/common/model/tokens/treeSitter/treeSitterTree.ts`, `.../tokenStore.ts` (`ListNode`), `.../treeSitterTokenizationImpl.ts` (`_getInjectionCaptures`), `.../treeSitterSyntaxTokenBackend.ts`, `.../cursorUtils.ts`.
- Extensions: `src/vs/workbench/services/extensions/common/extensionHostKind.ts`, `.../extensionHostManager.ts`, `.../extensionRunningLocationTracker.ts`, `.../abstractExtensionService.ts`, `.../extensions.ts` (`ActivationKind`), `src/vs/workbench/api/common/extHost.protocol.ts`, `.../extHostExtensionService.ts` (`$activateByEvent`), `.../extHost.api.impl.ts`, `src/vs/workbench/api/node/extensionHostProcess.ts`, `src/vs/workbench/api/browser/mainThread*.ts`.
- Cancellation: `src/vs/base/common/cancellation.ts` (`CancellationToken`, `CancellationTokenSource`, abort-signal adapters).
- View/IME: `src/vs/editor/browser/view/viewLayer.ts` (`ViewLayerRenderer`, `renderLine`), `.../viewController.ts`, `src/vs/editor/browser/controller/editContext/`, `src/vs/editor/browser/controller/mouseHandler.ts`.
- Files/search/config: `src/vs/platform/files/common/watcher.ts`, `.../files.ts`, `.../fileService.ts`, `src/vs/workbench/services/search/node/fileSearch.ts`, `.../ripgrepTextSearchEngine.ts`, `.../ripgrepSearchUtils.ts`, `.../rawSearchService.ts`, `src/vs/platform/configuration/common/configurationModels.ts` (merge order), `.../configurationRegistry.ts`.
- Built-in LSP-client extensions: `extensions/html-language-features/client/src/`, `extensions/css-language-features/client/src/`, `extensions/json-language-features/client/src/`, `extensions/typescript-language-features/`.
- License: `LICENSE.txt`, `README.md` (Code-OSS paragraph), `ThirdPartyNotices.txt`, `cglicenses.json`.

### ast-grep (`references/ast-grep/`)

- Core: `crates/core/src/lib.rs`, `crates/core/src/language.rs` (`Language`), `crates/core/src/source.rs` (`Doc`, `Content`, `Edit`), `crates/core/src/matcher.rs` (`Matcher`, `potential_kinds`), `crates/core/src/matcher/pattern.rs`, `crates/core/src/meta_var.rs`, `crates/core/src/node.rs`, `crates/core/src/replacer.rs`, `crates/core/src/ops.rs`, `crates/core/src/tree_sitter/mod.rs`.
- Languages: `crates/language/src/lib.rs` (`SupportLang`), `crates/language/src/registry.rs` (`with_languages`, expando records), per-language modules `crates/language/src/*.rs` (e.g. `rust.rs`).
- Config/rules: `crates/config/src/rule_config.rs`, `crates/config/src/rule_core.rs`, `crates/config/src/combined.rs` (`ast-grep-ignore`), `crates/config/src/rule_collection.rs`.
- CLI/LSP/dynamic: `crates/cli/src/run.rs`, `crates/cli/src/scan.rs` (`WalkParallel`), `crates/cli/src/verify.rs` (`parallel_collect`), `crates/cli/src/lsp.rs` (ignored test), `crates/lsp/src/lib.rs` (790 lines), `crates/dynamic/src/lib.rs`, `crates/dynamic/src/custom_lang.rs`.
- License: `LICENSE`, per-crate manifests under `crates/*/Cargo.toml`.

## 7. Open unknowns carried forward

- Lapce rope chunk size and undo internals: read `lapce-xi-rope` 0.4 source (version in `references/lapce/Cargo.lock`) and floem rev `9721065...` `crates/editor_core/src/{buffer,selection}.rs`.
- Lapce diagnostics debounce and config merge order: read `references/lapce/lapce-proxy/src/plugin/psp.rs` diagnostics path and `references/lapce/lapce-app/src/config.rs`.
- Zed GPUI text shaping, IME and AccessKit internals: GPUI sources are absent from this clone; fetch the `gpui` dependency pinned in `references/zed/Cargo.lock` and read its `text_system`/ platform input modules.
- Zed Apache-2.0 crate list: run `rg -l 'license = "Apache-2.0"' references/zed/crates/*/Cargo.toml`.
- VS Code LSP sync/debounce/cancellation inside `vscode-languageclient` and `vscode-languageserver-protocol`: not vendored under `src/`; read an installed extension's `node_modules` or the libraries' upstream repos.
- VS Code tree-sitter renderer slice constant and editor a11y file surfaces: read `treeSitterTree.ts` scheduling code and `src/vs/editor/browser/widget/` aria code directly.
- RSCode tree-sitter chunk behaviour on CRLF documents and its `CHUNK_SIZE_LINES` interplay with the app backend: covered in `references/rscode/docs/tree-sitter.md` ("In the app"); numeric CRLF offset deltas were not independently re-measured here.