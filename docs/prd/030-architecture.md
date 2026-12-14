# 030 — System architecture

| | |
|---|---|
| Status | Draft v0.2 |
| Depends on | [010](010-product-scope.md), [040](040-editor-substrate.md), [ADR-0001](../adr/0001-editor-substrate.md), [ADR-0003](../adr/0003-rust-tsx-split.md) |
| Owns | Process/thread model, crate graph, data flow, invariants, errors, storage |
| Last updated | 2026-12-14 |

## 1. Shape

scode is **one native application process** (MVP) built by NSH from:

- a TSX bundle (`src/`) running on QuickJS on NSH's engine thread;
- NSH's Rust `nsh/base` `Editor` component as the text surface and buffer owner;
- one nshm crate (`ext/scode-native`) exposing typed modules/classes to TSX and registering languages/highlighters;
- a Cargo workspace of pure Rust crates (`crates/*`) containing workspace, LSP, search, syntax, extensions and the document mirror;
- child processes for language servers (P0) and the extension host (M4).

```text
┌──────────────────────────────────────────────────────────────────────────────┐
│ scode process                                                                │
│                                                                              │
│  NSH host (AppKit / GTK / Win32 backend)                                     │
│  └─ main thread: layout, paint, input, accessibility                         │
│  └─ engine thread: QuickJS + TSX + sync Rust calls (one commit per turn)     │
│       ├─ TSX workbench (tabs, explorer, palette, status)                     │
│       └─ nsh/base Editor (Rust): rope · selections · undo · folding · find   │
│            │ typed nshm calls / events                                       │
│            ▼                                                                 │
│  ext/scode-native  (FFI bridge + language/highlighter registration)          │
│            │                                                                 │
│  ┌─────────┴────────────── our runtime ──────────────────────────────┐       │
│  │ scode-doc (shadow document + diff + revisions)                     │       │
│  │ scode-workspace (fs, watch, config) · scode-index (fff)  io(1)     │       │
│  │ scode-lsp (tokio) · scode-search (pool) · scode-ext (M4)           │       │
│  └─────────┬──────────────────────────────────────────────────────────┘       │
│            │ stdio JSON-RPC                          │ stdio/UDS RPC          │
│            ▼                                         ▼                        │
│   language servers (child procs)             extension host (M4 process)     │
└──────────────────────────────────────────────────────────────────────────────┘
```

### Why one process first

- NSH apps are one process; the Editor, TSX and our sync modules share the engine thread, so cheap
  calls (command dispatch, viewport metadata, settings read) cost microseconds and no serialization.
- Crash isolation is only needed for **untrusted** code: LSP servers and extensions are child
  processes. Our core is ours and is tested/fuzzed.
- A split process doubles state ownership around the Editor, which we do not control at the buffer
  level. Revisit only if profiling shows QuickJS pauses or sync-call latency affecting typing.

## 2. Threads and ownership

| Thread | Owns | Never does |
|---|---|---|
| **NSH main** | Native view tree, paint, input events, accessibility | Disk I/O, parsing, waiting on channels, LSP calls |
| **NSH engine** (QuickJS) | TSX state, Editor instance, sync nshm calls, signals | Blocking I/O, long parsing, LSP round-trips |
| **IO** (1) | File read/write, watcher, encoding, index build, session/state | Touching the Editor, TSX or LSP sockets |
| **LSP** (tokio) | Server processes, JSON-RPC, routing, debounce/cancel, position mapping | Mutating the Editor |
| **Search pool** (N) | Workspace walker, literal/regex/ast-grep matching | UI updates (batched events only) |
| **Highlighter** (inside nsh-base, off engine thread) | tree-sitter parse/tokenization for registered languages | Disk I/O, LSP |
| **Extension host proc** (M4) | wasmtime instances, extension state | Direct buffer access (RPC only) |

Communication:
- TSX ↔ Rust sync calls: nshm module/class methods (same turn) — budget ≤ 1 ms each.
- Rust ↔ TSX async: `async fn` returns a Promise; long work returns a handle/id and reports via
  signal/callback. High-frequency numerics use NSH animated values, not JS turns.
- Rust ↔ LSP/search/IO: bounded channels + revision-tagged events; UI-facing events are coalesced
  to one batch per frame.

**Backpressure:** channels bounded (IO 256, LSP 512, search 32). Coalescable events (highlight,
progress, diagnostics) are latest-wins. Only commands and save requests may wait briefly; they never
originate on the main thread.

**Cancellation:** every LSP request and search has a token. Editor events carry request `id`
(completion, definition, inline completion); our client must call the matching `present*`/`hide*`
with that id so stale answers are not shown. Hover and code action have no id; the Editor drops
stale answers, we only cancel the LSP token.

**Tokio → engine handoff (N3):** tokio threads never touch NSH or TSX. Results are posted to a
bounded channel; `scode-native` drains it on the next engine turn, drops payloads whose
`(request_id, rev)` is stale, batches signal/callback updates to ≤ 30 Hz, and then returns. This is
the only crossing between the LSP runtime and the UI.

## 3. Crate graph

```mermaid
graph TD
  UI[ext/scode-native<br/>nshm bridge] --> DOC[scode-doc]
  UI --> SYN[scode-syntax]
  LANG[scode-languages] --> SYN
  UI --> SRCH[scode-search]
  UI --> LSP[scode-lsp]
  UI --> WS[scode-workspace]
  UI --> IDX[scode-index]
  UI -.M4.-> EXT[scode-ext]
  SRCH --> DOC
  SRCH --> SYN
  LSP --> DOC
  WS --> PROTO[scode-proto]
  IDX --> PROTO
  SRCH --> IDX
  EXT --> PROTO
  DOC --> PROTO
  SYN --> PROTO
```

| Crate | Responsibility | Depends on | Forbidden |
|---|---|---|---|
| `scode-proto` | IDs, ranges, positions (UTF-8/UTF-16), revisions, deltas, error codes, RPC DTOs | serde, smallvec | tokio, nsh, UI |
| `scode-doc` | Shadow document of the Editor, diff (imara-diff), revision stream, line index, UTF-16 conversion, save snapshot | proto, ropey (=1.6.1), imara-diff (=0.2.0) | tree-sitter, LSP, I/O, nsh |
| `scode-syntax` | tree-sitter grammar host, queries, highlighter implementation for NSH's `register_highlighter`, fold data | proto, tree-sitter (=0.27.3), tree-sitter-highlight (=0.27.3) | LSP, UI, disk (loaders injected), doc |
| `scode-languages` | Language packs: grammar crate, queries, comment/indent metadata, LSP recipe id | syntax, proto | UI, LSP |
| `scode-search` | Workspace text search (grep-searcher/grep-regex), ast-grep structural engine, result streaming/cancellation | doc, syntax, index, proto, grep-searcher (=0.1.18), grep-regex (=0.1.15), regex (=1.13.2), memchr (=2.8.4), ignore (=0.4.35), nucleo-matcher (=0.3.1, M2) | UI |
| `scode-workspace` | FS abstraction, watcher, encoding, settings, session, backup | proto | text/editor |
| `scode-index` | `FileIndex` trait, `fff-search` wrapper (frecency, watcher, snapshot), ignore fallback, quick-open ranking | proto, fff-search (=0.12.0), ignore | UI, LSP, text search |
| `scode-lsp` | Client, transport, lifecycle, routing, position mapping, capability cache | proto, doc (read-only), async-lsp (=0.2.4), lsp-types (=0.95.1), tokio | UI |
| `scode-ext` | Extension ABI, wasmtime host, capability checks, RPC | proto, wasmtime (=50.0.4), wasmtime-wasi (=50.0.4, p2) | doc (snapshots only) |
| `scode-native` (ext/) | nshm exports, command registry glue, Editor event wiring, language registration, i18n | all cores, nsh-core, nsh-base, rust-i18n (=4.2.4) | business logic |
| `scode-bench` | Divan/Criterion benches, fixtures, result schema | all cores | release binary |

Rules enforced in CI:
1. `cargo tree -p scode-doc | grep -E 'nsh|tree-sitter|tokio'` must be empty.
2. No core crate exposes `nsh_core`/`nsh_base` types or `serde_json::Value` in its public API.
3. Dependency direction is acyclic; `cargo-deny` bans duplicate major versions > 1.
4. `#![deny(missing_docs)]` on proto/doc/lsp/workspace; `#![forbid(unsafe_code)]` everywhere except audited FFI.

## 4. Document model and revision flow

The Editor is authoritative. `scode-doc` mirrors it:

```rust
pub struct DocId(u32);
pub struct Revision(u64);                 // monotonic per document
pub struct TextEdit { pub start_utf16: u32, pub end_utf16: u32, pub new_text: Arc<str> }
pub struct DocDelta { pub doc: DocId, pub from: Revision, pub to: Revision,
                       pub edits: Vec<TextEdit>, pub full_len_utf16: u32 }
```

Sources of change:
1. **User typing** → Editor `onChange({ value })` (whole text today). Until the upstream delta patch
   lands (ADR-0002), `scode-doc` diffs only for files ≤ 256 KB; above that the mirror is refreshed on
   idle (150 ms) and LSP uses full sync. The delta patch is the M1 path, not a later optimization.
2. **Programmatic edit** (LSP `edit()`, extension, formatter, external reload) → the caller also
   tells `scode-doc` the edits it applied; the next `onChange` is validated against them (no double
   delta). If they disagree, the mirror resyncs from the whole value and logs.
3. **File reload** → full replace with revision bump and an `ExternalReload` marker.

Delta source: the upstream edit event when it lands; until then, diff only for files ≤ 256 KB.
Above that, the mirror is refreshed on idle (150 ms) and LSP uses full sync. Files > 20 MB have LSP
off by default; never above 100 MB. The delta patch is the M1 gate, not a later optimization
(ADR-0002).

**Invariant:** the mirror length (UTF-16) equals the length of `await EditorRef.value()` after every drain; a
mismatch triggers a full resync and a metric, never a silent divergence.

## 5. Hot paths and call budgets

| Path | Budget | Mechanism |
|---|---|---|
| Key event → Editor paint | ≤ 16 ms p95 | NSH native input + Editor; no JS in the keystroke path except commands |
| Editor `onChange` → mirror delta | ≤ 2 ms at ≤ 256 KB; large files deferred to idle | diff on engine thread only below the cap; yield to UI |
| LSP `didChange` enqueue | ≤ 1 ms | bounded queue, debounce 75–150 ms |
| Completion event → Rust request | ≤ 1 ms | sync call into client; request async |
| Completion result → `presentCompletions` | ≤ 2 ms | direct call with request id |
| Diagnostics → decorations | ≤ 2 ms | batch build, batched replace by owner (no id diff) |
| Save (small file) | ≤ 20 ms to ack, disk async | pull value once; atomic write on IO thread |
| Workspace search start | ≤ 30 ms to first worker | walker starts, streaming results |
| File index update (watcher) | ≤ 5 ms per batch | coalesced 75 ms window |

If a call exceeds budget twice in a row in debug builds, log `slow-call` with a stack sample. Perf CI
runs the same probes.

## 6. Command and event flow

```text
User types in Editor (native input, no JS)
  → Editor internal buffer/undo/paint
  → onChange({ value })  (whole text today; delta event requested upstream)
  → scode-doc.diff(old, new) → DocDelta + Revision
  → subscribe:
      ├─ scode-lsp: debounce → didChange(delta or full text)
      ├─ scode-workspace: mark dirty (no disk)
      └─ scode-search: invalidate match ranges in edited ranges

LSP completion request:
  Editor.onCompletionRequest({id, offset, position, query, …})
  → scode-native → scode-lsp.request(id, …)
  → server response
  → EditorRef.presentCompletions(id, items)   // stale id is a no-op
  → accept → EditorRef.edit() → onChange → mirror delta (validated)

Diagnostics:
  server publishDiagnostics → scode-lsp (debounce/merge)
  → scode-native → Editor props diagnostics[] (UTF-16 positions)
```

**Staleness rule:** every async payload carries `(doc_id, rev)` or the NSH request `id`.
Receivers drop stale payloads; completion/definition call `hide*` when a newer request supersedes
an older one. Hover/code action rely on the Editor's own staleness handling.

## 7. Error model

- `ScodeError` enum in `scode-proto` with stable codes: `E_IO`, `E_NOT_FOUND`, `E_CONFLICT`,
  `E_ENCODING`, `E_LSP`, `E_LSP_TIMEOUT`, `E_PARSE`, `E_CANCELLED`, `E_PERMISSION`,
  `E_UNSUPPORTED`, `E_INTERNAL`.
- Core APIs return `Result<T, ScodeError>`; no panics for user-triggered failures.
- The nshm bridge catches panics at every exported function (`catch_unwind`), logs, and returns
  `E_INTERNAL`; the UI shows a toast with the log path.
- LSP/extension failures are typed but never fatal: circuit breaker per server/extension.
- Every error has: code, message, detail (optional), retryable, source (server id, path).

## 8. Configuration

Layers (highest wins):
1. Built-in defaults (schema-generated).
2. User: `<config>/settings.json` (JSONC).
3. Compatibility: `<workspace>/.vscode/settings.json` (read-only, P1).
4. Workspace: `<workspace>/.scode/settings.json` (overrides compat).
5. Environment overrides: `SCODE__SECTION__KEY` (debug only).

- Schema lives in `scode-proto::config`, exported to JSON Schema for the TSX settings UI.
- Reload debounced 100 ms; invalid keys warn once, never block.
- Secrets never live in settings; LSP env vars reference the OS environment/keychain (P2).

## 9. Storage layout

macOS `~/Library/Application Support/scode`, Linux `$XDG_DATA_HOME/scode`:

```text
scode/
├─ state.json            # UI geometry, theme, recents, window state
├─ sessions/<ws-hash>.json
├─ workspaces/<ws-hash>/ # file index, trust, watcher hints
├─ logs/scode-YYYYMMDD.log (rotating 10 MB × 3)
├─ backups/<doc-hash>.bak   # rolling backup per dirty doc
└─ extensions/            # installed .scx packages + state
```

- Atomic writes (temp + rename); schema-versioned, unknown keys preserved.
- No SQLite in v1. LMDB exists only inside `scode-index` (fff), as an external, resettable cache. SQLite is introduced only if session/search history outgrows JSON (ADR-0008).
- Session restore tolerates missing/corrupt entries: drop, log, continue.

## 10. Logging and diagnostics

- `tracing` spans per document/request; INFO default, `SCODE_LOG` for debug.
- Per-session log file; secrets scrubbed; file contents never logged.
- "Copy diagnostics" produces version, OS, backend, workspace stats, last 200 log lines, LSP/extension states. No upload.
- Crash: panic hook writes `crash-<ts>.json` + backtrace; next launch offers restore/report copy.

## 11. Build and packaging

- Cargo workspace, `resolver = "3"`, edition 2024; MSRV 1.97 (the floor `nsh-base 0.9.0` declares).
- NSH is pinned `=0.9.0` with a matching CLI; `nsh-compat` has no frozen release yet, so upgrades
  run the compat suite and a UI smoke first. Vendor an `nsh-base` patch only for a documented U
  item (ADR-0002/0011).
- Dev: `cargo check`, `nsh run --target macos`, `nsh test`.
- Release: `lto = "thin"`, `codegen-units = 1`, `strip = "debuginfo"`; split symbols archived.
- Linker: lld (Linux), system ld64/ld64.lld (macOS), link.exe (Windows); sccache in CI.
- PGO/BOLT after M5; measure first.
- macOS universal binary P1, notarized .app/.dmg; Linux .tar.gz + .deb P1; Windows .zip + MSI P1.
- NSH packaging builds the app bundle; CI wraps signing/notarization. Release pipeline, symbols and SBOM: [140-release.md](140-release.md).

## 12. Invariants (enforced by review + tests)

1. The Editor owns the buffer and undo; `scode-doc` is a mirror, never an authority.
2. Every mirror change increments revision exactly once and emits exactly one delta.
3. TSX never holds a text copy across turns; it holds `(doc, rev, range)` or pulls on demand.
4. All blocking operations are cancellable; cancellation is checked at chunk boundaries (≤ 10 ms).
5. No unbounded queues; coalescable events are latest-wins.
6. Child processes are supervised with exponential backoff (max 5, then manual).
7. No core crate reads the network.
8. Any persisted state is schema-versioned and validated on read.
9. Locale is a scode-owned reactive signal; `rust_i18n::set_locale` is called only from the
   locale store, never from render paths or static caches.
10. No `salsa` (or another incremental query engine) enters a core until the M1 gates in
   `research/rust-runtime-audit.md` §4 pass with measurements.

## 13. Open questions

- Exact shape of the upstream edit-delta event and whether it includes UTF-16 offsets (ADR-0002).
- Does `EditorRef.value()` copy the whole string, and what is the cost at 10/50/200k lines? S4 measures.
- Can `register_highlighter` run tree-sitter within the documented time budget and reuse one parser per document? S4/worker C follow-up.
- QuickJS GC pauses with 500 visible nodes and frequent diagnostics batches: measure at M1.
- Whether `Editor` emits enough selection events for multi-cursor LSP requests or we query on demand (`selections()`).

## 14. State migrations

- Every persisted file has `"schema": N` at the root. Readers accept N and N-1; older files are
  migrated on load and written back atomically.
- Migration functions are pure (`old -> new`), unit-tested with fixtures from each previous release;
  a failed migration backs up the file and starts from defaults, never blocks launch.
- Session files are best-effort: unknown fields are dropped after migration, missing tabs are skipped.
- Index/LMDB caches are not migrated; on schema mismatch they are deleted and rebuilt.
- Release checklist includes opening a workspace created by the previous stable build.
