# 090 — Workspace, files and I/O

| | |
|---|---|
| Status | Draft |
| Depends on | [030](030-architecture.md), [ADR-0010](../adr/0010-file-index.md) |
| Owns | FS model, watcher, index, save/conflict, encoding, settings, session, trust |
| Last updated | 2026-12-14 |

## 1. Job

Open a folder, list it fast, notice every relevant change, save without ever losing bytes, and keep
the file index warm enough that quick open feels instant. All disk work outside the UI/engine thread.

## 2. File service

```rust
pub trait FileSystem: Send + Sync {
    fn read(&self, path: &Path, max: usize) -> Result<FileBytes>;
    fn write_atomic(&self, path: &Path, bytes: &[u8], opts: WriteOptions) -> Result<WriteReport>;
    fn metadata(&self, path: &Path) -> Result<Metadata>;
    fn read_dir(&self, path: &Path) -> Result<Vec<DirEntry>>;
    fn create_dir_all(&self, path: &Path) -> Result<()>;
    fn rename(&self, from: &Path, to: &Path) -> Result<()>;
    fn remove(&self, path: &Path, trash: bool) -> Result<()>;
}
```

- v1 implementation: local disk only (`std::fs` + platform trash). Virtual/remote providers are P2.
- All paths canonicalized on entry (symlinks resolved for security checks, but the workspace root
  keeps its original spelling for display).
- Reads are chunked (1–4 MB) and cancellable; a 100 MB file is never read in one allocation unless
  the large-file path asks for it.
- Writes: temp file in the same directory, `fsync` policy = file + dir by default, then rename;
  preserve permissions; never truncate the target before the new bytes are on disk.
- Delete: OS trash by default; permanent delete requires confirmation (shift-click or settings).
- Errors carry path + OS code; UI shows a non-modal banner with retry.

## 3. Watcher

- Open-file/settings watcher (separate from fff's index watcher): `notify` +
  `notify-debouncer-full`, 75 ms debounce from the first event, coalescing rules:
  - create+delete within window → drop;
  - delete+create same path → modified;
  - rename pairs collapsed when inode/IDs match.
- One watcher per workspace root; subdirectories added lazily as the index discovers them.
- Ignore: `.git`, `.hg`, `.svn`, `node_modules`, `target`, `.nsh`, plus `.gitignore` (nested),
  `.ignore`, `.scodeignore`; user excludes in settings.
- Overflow: if the OS queue overflows, mark the workspace "rescan needed" and rebuild the index
  incrementally; never silently miss changes.
- Watcher events update: index (paths), open-buffer clean/dirty state (external change), explorer
  rows for visible directories, quick-open entries.
- Debounce output is a batch: `Vec<FsEvent> { kind, path, old_path? }`, ≤ 1k per batch; larger
  batches are summarized and trigger a rescan.

## 4. File index and quick open (fff)

- Engine: `scode-index` wraps `fff-search` (`FilePicker`) behind a `FileIndex` trait; fallback
  `IgnoreIndex` (no persistence) if fff fails to initialize or the audit fails. Pin
  `fff-search = "=0.12.0"` with `default-features = false, features = ["ripgrep"]` (0.12.0 has
  no `gitoxide` feature; Git status deferred);
  never enable `zlob` or `libgit2`; `FilePickerOptions` disables the mmap/content cache
  (`enable_mmap_cache=false`, `enable_content_indexing=false`, zero cache budget) until benched;
  never call fff's `init_tracing`/`install_panic_hook` (ADR-0010). A runtime self-test asserts our
  SIGSEGV/panic hooks are unchanged after index init.
- Build: background thread, incremental, cancellable, **in memory**; first root entries appear
  < 100 ms; full index of 100k files ≤ 2 s warm, ≤ 10 s cold on reference hardware. Optional
  `LayerSnapshot` (rkyv) persists the index; fingerprint it by fff version + ignore rules and treat
  it as a cache, never a source of truth.
- Storage: two small LMDB envs for **frecency and query history only**
  (`workspaces/<hash>/lmdb-v1/{frecency,queries}`, ≤24 MiB total, no schema migration; destroy on
  decode failure) plus the optional snapshot. LMDB is not the file index. If it cannot open, ranking
  degrades and one warning is shown; search still works.
- Ranking: frecency (fff) + path-position heuristics; the wrapper enforces the 500k-entry cap
  (fff has none) and increases scan throttling above it; beyond the cap, index directories on demand.
- Watch: fff's callback API is adapted into one channel-backed handle; fff debounces 50 ms, we
  coalesce to a 75 ms UI batch (no user-visible promise depends on the exact number).
- Quick open (Ctrl+P): query is parsed by fff (supporting path fragments, typo tolerance); results
  limited to 50; UI renders 12; p95 first results ≤ 50 ms at 100k files warm, ≤ 80 ms cold while
  indexing.
- Ignore parity: search uses `ignore` directly, so gitignore/global excludes apply; the fff
  quick-open index may still contain custom-excluded files until the wrapper post-filters them
  (M1 spike: post-filter vs walker patch). `.gitignore` changes trigger a targeted rescan.
- Privacy: index contents stay local; no telemetry; a "Clear index" command deletes it.

## 5. Workspace search

- Engine: `grep-searcher` + `grep-regex` in-process (`scode-search`), parallel walk via
  `ignore`; no child process per search, no fff-grep. Streaming via `Sink` callbacks; the sink
  checks the search token per match and the walker per file, so Esc cancels at line/file
  granularity. mmap off by default; opt-in auto-mmap only for files >1 MiB on non-macOS, never
  for files open writable in the editor. A bigram prefilter over the fff index is a fallback
  only if the 100k-file budget fails in benchmarks.
- Query: pattern, case (smart/sensitive/insensitive), whole word, regex, include/exclude globs,
  max results (default 10k), context lines (P1).
- Streaming: results in walk order with a cursor; UI batches at 30 Hz; first results ≤ 1.5 s on
  100k files; cancel kills workers at match boundaries (Sink) and file boundaries (walker);
  reaching the result cap sets `truncated=true`.
- Binary/large files skipped by default (> 5 MB, NUL bytes); symlinks not followed unless enabled.
- Replace in files (P1): preview + per-file atomic apply through the file service; one undo per file.
- Structural search is separate (`ast-grep`, [050](050-syntax-intel.md)).

## 6. Save, dirty state and conflicts

State per document: `{ path, mirror_revision, saved_revision, disk_mtime, disk_hash, dirty }`.

Save (Ctrl+S):
1. Suspend composition; flush LSP `didChange` (best effort, non-blocking).
2. `await EditorRef.value()` once; compare hash with mirror; re-check revision, then write.
3. Write atomically on the IO thread; then stat the file and record mtime/hash/size.
4. Mark saved; show a subtle status flash; update index if the path is new.
5. Save all: sequential per file, abort on first hard error with a summary.

Conflict (file changed since last read):
- Clean buffer: reload silently, preserve cursor by anchor (S1: line/col clamp), toast.
- Dirty buffer: banner "Changed on disk" with:
  - **Compare** (P1): read-only `DiffView`;
  - **Reload** (discard my changes; requires confirm if > 1 undo group);
  - **Keep mine** (overwrite on next save; banner clears).
- Deleted on disk: banner with Save as…/Close; buffer remains dirty.
- Read-only file/FS: save fails with a clear error; "Save as…" offered.

Crash safety:
- Before the first write of a dirty doc, write a backup to `backups/` (rolling, one per doc);
  remove after a successful save + 24 h.
- On startup, detect backups newer than the file and offer restore.

## 7. Encoding and line endings

- Detect BOM (UTF-8, UTF-16 LE/BE) → else UTF-8 validity check on a sample → else fallback
  `chardetng` guess with a confidence threshold → else Latin-1.
- Decode to a `String`; invalid sequences replaced with U+FFFD and a warning; saving in a lossy
  state requires confirmation ("This file is not valid UTF-8; saving will replace invalid bytes").
- EOL: detect dominant style (LF/CRLF/CR); normalize to `\n` internally (the Editor does this);
  save with the chosen style. Status bar toggle changes style and marks dirty.
- Mixed EOL: warn once, keep dominant; per-line preservation is out of scope.
- Large files: read-only mode may use a lossy/plain view; never save from a lossy view.

## 8. File operations

- New file/folder: optimistic row + create on disk; rollback row on error.
- Rename: validate name, refuse path separators/reserved names, update index and open buffers
  (Editor path state + LSP `didRenameFiles` where supported).
- Delete: trash by default; close tabs after success; keep backups until trash confirm.
- Copy/paste path, reveal in OS file manager, open with default app (P2).
- All operations are cancellable and serialized per path to avoid races.

## 9. Settings

- Schema in `scode-proto::config`; JSONC files; precedence: defaults < user < `.vscode` compat
  (read-only) < `.scode` workspace < env (debug).
- Validation on load and on edit; unknown keys preserved with a warning; type errors fall back to
  default and surface in the settings UI.
- Live apply: settings watcher → typed config snapshot → subscribers (Editor font, theme, LSP env,
  search excludes, autosave). Apply within 100 ms.
- Settings UI: schema-driven form for ~30 common keys + "Edit JSON" escape hatch; per-key scope
  chips; reset.
- Secrets: never in settings; LSP env can read from the process environment; keychain P2.

## 10. Session and state

- Persist per window: geometry, theme, activity panel, sidebar width, open tabs (path, cursor,
  scroll, language override, preview flag), active tab, recent files, search history (optional).
- Persist per workspace: trust state, index stats, excludes, last active file.
- Save debounced 500 ms and on quit; atomic writes; schema version + migration; corrupt file →
  rename to `.bak`, start clean, notify.
- Restore after window shows: restore tabs progressively; never block first paint on session I/O.

## 11. Workspace trust

- Trusted: canonical path + user confirmation; stored per workspace hash.
- Untrusted: no extensions, no LSP spawn, no tasks, no workspace settings execution (settings read
  still allowed, but dangerous keys ignored), no auto-save to outside workspace.
- "Trust parent" applies to subfolders; longest-prefix wins; revocation immediate (restarts LSP).
- Prompt on open for new workspaces; remembered; "Restricted mode" banner with Trust button.

## 12. CLI and OS integration

- `scode [path...]` opens files/folders; `--new-window`, `--wait` (P1), `--goto file:line:col`.
- Single instance: second launch forwards args/cwd to the running app (NSH `singleInstance`);
  no window if the app is not running → start and open.
- File associations via `nsh.json fileTypes`; macOS `open -a`, Linux xdg, Windows "Open with".
- Recent workspaces: last 20, missing paths greyed, clearable.

## 13. Performance budgets

| Path | Budget |
|---|---|
| Open folder → first explorer rows | ≤ 100 ms |
| Index 100k files (warm) | ≤ 2 s |
| Quick open first results | ≤ 50 ms p95 (warm) |
| Workspace search first results | ≤ 1.5 s on 100k files |
| Watcher batch → UI update | ≤ 16 ms per frame, ≤ 100 ms total |
| Save 1 MB file | ≤ 20 ms ack, ≤ 100 ms durable |
| Settings change → applied | ≤ 100 ms |
| Session restore (100 tabs) | ≤ 100 ms after window ready |

## 14. Failure modes

| Failure | Behavior |
|---|---|
| Disk full | Save fails, original intact, banner with path + retry |
| Permission denied | Same, plus "Open containing folder" |
| Watcher overflow | Mark rescan, rebuild index incrementally |
| Index corrupt | Delete/recreate, warn once |
| LMDB unavailable | `noop` stores + warning; search/quick-open still work (ranking degrades); IgnoreIndex only if index init fails |
| Symlink loop | Do not follow by default; depth cap when enabled |
| Huge dir (1M files) | Cap index, show "partial index" notice, on-demand listing |

## 15. Acceptance criteria

1. Open/save/rename/delete never lose or corrupt data across kill -9 tests (backup restore).
2. External change flows (clean/dirty/deleted) match §6 on macOS/Linux; Windows at M5.
3. Quick open meets its budget on a 100k-file fixture; index survives restart.
4. Workspace search is cancellable and leaves no worker running after Esc.
5. Encoding/EOL matrix passes (UTF-8/8-BOM/16LE/16BE/Latin-1, LF/CRLF/CR, mixed).
6. Session restore is correct after crash and after version upgrade (migration test).
7. Trust gating prevents LSP/extension activation in untrusted folders (test).
8. No network access from workspace/index code.

## 16. Appendix — core settings (v1)

| Key | Type | Default | Scope |
|---|---|---|---|
| `editor.fontFamily` | string | bundled JetBrains Mono | user |
| `editor.fontSize` | number | 13 | user |
| `editor.lineHeight` | number | 20 | user |
| `editor.tabSize` | number | 4 | workspace |
| `editor.insertSpaces` | bool | true | workspace |
| `editor.wordWrap` | enum | `off` | user |
| `editor.formatOnSave` | bool | false | workspace |
| `files.autoSave` | enum | `off` | user |
| `files.autoSaveDelay` | number | 1000 | user |
| `files.encoding` | string | `auto` | workspace |
| `files.eol` | enum | `auto` | workspace |
| `files.exclude` | glob[] | `.git`, `node_modules`, `target` | workspace |
| `search.exclude` | glob[] | inherits `files.exclude` | workspace |
| `search.maxResults` | number | 10000 | user |
| `editor.largeFileMb` | number | 20 | user |
| `editor.readOnlyMb` | number | 100 | user |
| `workbench.theme` | string | `system` | user |
| `workbench.zoom` | number | 1.0 | user |
| `workbench.panelHeight` | number | 240 | workspace |
| `lsp.enabled` | object | per language | workspace |
| `lsp.recipes` | object | built-ins | user |
| `keybindings` | object | defaults | user |
| `telemetry` | — | absent (never) | — |
| `updates.check` | bool | false | user |
| `updates.channel` | enum | `stable` | user |
| `extensions.enabled` | string[] | `[]` | workspace |
| `editor.minimap` | bool | false | user |
| `editor.cursorBlink` | bool | platform | user |
| `security.workspaceTrust` | enum | `prompt` | user |
| `index.maxFiles` | number | 500000 | user |

Schema is generated to JSON Schema; the settings UI shows the subset marked `common: true`.
