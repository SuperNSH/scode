# 010 — Product scope and acceptance criteria

| | |
|---|---|
| Status | Draft |
| Depends on | [Master PRD](../README.md) |
| Owns | Feature list, priorities, acceptance criteria, exclusions |
| Last updated | 2026-12-14 |

## 1. Product statement

SuperCode opens a folder in under a third of a second and is ready to type before the window finishes
animating. It does the 20 things a working programmer does every hour, with keyboard-first flows,
and refuses to grow into a platform.

**Positioning:** "A native editor that feels like a terminal and looks like a modern IDE."
**Anti-positioning:** not a VS Code replacement, not a platform, not an AI product.

## 2. Scope rules

1. A feature is P0 only if a persona uses it **daily** and its absence makes the editor unusable.
2. Every P0 feature has: a user story, acceptance criteria (numbered `F-xx`), a performance budget, and a test type.
3. Anything requiring a second runtime (Node, browser, Python) is P2 unless it is an LSP server.
4. UI for a feature ships only when its core is benchmarked; no placeholder panels.
5. "Extension support" means the **host**, not an ecosystem. The ecosystem is later.

## 3. Personas and jobs (condensed)

**P1 Solo builder.** Opens 3–10 repos a day, 10–100k files. Cares about: startup, tab switching,
Ctrl+P, find, save, LSP correctness, memory. Abandons tools that lag on keystroke or take >2 s to start.

**P2 Agent operator.** Watches agents write files, reviews diffs, jumps to errors, reruns builds.
Cares about: external change reload, huge files, structural search, stable cursor when the file changes
underneath, "reopen closed tab", no modal surprises.

**P3 Polyglot.** 4–6 languages, several LSP servers. Cares about: per-language config, server health
visibility, graceful fallback when a grammar/server is missing.

## 4. End-to-end workflows (P0)

### W1 — Open and type
1. Launch with no args → welcome surface with recents, "Open Folder…", "Open File…".
2. Pick folder → explorer populates progressively; first file opens on double-click or Ctrl+P.
3. Type immediately; highlighting appears within one frame; diagnostics stream in later.
4. Save with Ctrl+S; if the file changed on disk, a non-modal conflict banner offers Reload / Overwrite / Compare.

### W2 — Find and fix
1. Ctrl+F in file, regex toggle, match count, Enter/Shift+Enter navigation.
2. Ctrl+Shift+F workspace search: query, include/exclude globs, case/regex toggles, streaming results grouped by file.
3. Click result → open at line/column, search panel collapses to a strip.
4. Error from LSP → status bar badge; F8 next diagnostic; diagnostics panel lists all with severity filters.

### W3 — Refactor with LSP
1. Rename symbol (F2) → inline input, preview count, apply; edits applied as one undo transaction.
2. Format document (Shift+Alt+F); format selection (P1); "Organize imports" via code action.
3. Go to definition (F12), peek (Alt+F12, P1), references (Shift+F12), hover (Ctrl+K Ctrl+I).
4. Completion: trigger on typing after 1 char or Ctrl+Space; filter-as-you-type; accept with Enter/Tab; no blocking of typing.

### W4 — Work with agents / external edits
1. Agent writes file on disk → buffer reloads if clean; if dirty, conflict banner with diff summary.
2. Ctrl+P finds newly created files without a manual refresh (end-to-end watcher latency ≤ 300 ms; internal batch 75 ms).
3. Structural search (P1 UI): pattern like `console.log($A)` across the workspace, preview, replace.

### W5 — Configure and extend
1. Command palette (Ctrl+Shift+P) lists every command, including extension commands.
2. Settings UI for the 30 common settings; everything else in JSON with schema completion.
3. Install extension from a `.scx` file or Git URL (P1); permissions shown before enabling; disable/uninstall without restart.

## 5. Feature register

Numeric thresholds in this register are acceptance **targets** until a named harness produces
numbers; test types are named where the row is otherwise untestable. Default test mapping:
workbench/editor flows → headless `nsh test`; file/save/encoding → Rust integration tests; LSP →
mock server + headless; TLA-mirrored state → property tests; any latency/RSS number → the harness in
[100](100-performance.md). A row with no measurable clause is incomplete, not implicitly passing.

Priorities: **P0** MVP, **P1** next, **P2** later/never. Each row is testable.

### 5.1 Shell and navigation

| ID | Feature | P | Acceptance criteria |
|---|---|---|---|
| F-01 | Window + workbench layout | P0 | Single window per workspace; explorer/tabs/editor/status bar; restores geometry and open tabs on relaunch — restore ≤100 ms after window ready; no layout shift after first paint |
| F-02 | Open folder / file | P0 | Native dialog, CLI arg, drag-drop, recents; folder with 100k files shows root entries ≤ 100 ms, full tree lazily |
| F-03 | Command palette | P0 | Fuzzy search over ≥ 100 commands ≤ 16 ms per keystroke at 10k entries; shows keybinding; executes without mouse |
| F-04 | Quick open (Ctrl+P) | P0 | Fuzzy file finder over `fff` index; first results ≤ 50 ms for 100k files warm; respects .gitignore; cold index of 100k files ≤ 2 s in background |
| F-05 | Tabs | P0 | Open/close/reopen, dirty dot, middle-click close, Ctrl+Tab MRU, overflow menu; 50 tabs no jank — 50 tabs: switch ≤50 ms p95; no frame >16 ms |
| F-06 | Explorer operations | P0 | New file/folder, rename, delete (trash by default), copy path, reveal in OS; optimistic UI + rollback on error — op ack ≤100 ms p95; rollback on error |
| F-07 | Status bar | P0 | Language, cursor line:col, selection count, encoding, EOL, LSP state, diagnostics counts; click targets open pickers — status updates ≤16 ms; no stale values |
| F-08 | Themes | P0 | Light/dark/system; theme JSON with ~40 tokens; live switch < 50 ms; no flash on startup |
| F-09 | Split panes | P1 | Horizontal/vertical, drag resize, per-pane tabs |
| F-10 | Minimap | P2 | — |
| F-11 | Zen mode | P1 | Hide chrome, restore on exit |
| F-12 | Multi-window | P2 | — |

### 5.2 Editor

| ID | Feature | P | Acceptance criteria |
|---|---|---|---|
| F-20 | Text input | P0 | Insert, newline, delete/backspace, tab/shift-tab, paste (multi-cursor aware), IME composition with preview; undo groups per typing run — insert/delete p95 ≤16 ms incl. paint (100 §2) |
| F-21 | Selection | P0 | Mouse drag, double-click word, triple-click line, shift-click, shift+arrows, select-all, column selection (Alt+drag) P1 — selection drag p95 ≤16 ms |
| F-22 | Multi-cursor | P0 | Alt+click add, Ctrl+D next occurrence, Ctrl+Shift+L all occurrences; independent selections; edits replicate predictably; 1k cursors edit ≤ 30 ms p95 (100 §2); (test: perf harness) |
| F-23 | Undo/redo | P0 | Coalesced typing, selection restore, survives save; redo cleared on new edit; memory measured per tab in S4 (Editor owns history) — undo/redo p95 ≤20 ms @10k lines; memory measured in S4 |
| F-24 | Find/replace | P0 | Literal + regex, case/word toggles, replace one/all, preserve case (P1); next match ≤ 30 ms p95 at 10 MB/100k matches (100 §2); viewport-first |
| F-25 | Go to line | P0 | Ctrl+G, accepts line or line:col — goto ≤16 ms |
| F-26 | Bracket matching | P0 | Highlight pair at cursor; unmatched bracket indication; uses tree-sitter when available, fallback scanner — match/highlight ≤1 ms after cursor move |
| F-27 | Auto-indent | P0 | Editor auto-indent + whole-line indent rule; paste keeps indentation; Tab inserts spaces per settings. Grammar-accurate newline indent needs upstream U10 (P1). — auto-indent ≤1 ms; paste preserves indentation |
| F-28 | Comment toggle | P0 | Line comment per language; block comment P1 — toggle ≤16 ms |
| F-29 | Folding | P1 | Tree-sitter fold ranges; gutter chevrons; folded state is a hint (typing inside unfolds), re-asserted via `foldRanges` after edits |
| F-30 | Soft wrap | P1 | Off by default; display-map support required |
| F-31 | Vim mode | P2 | — |
| F-32 | Snippets | P0 (LSP) / P1 (local files) | LSP snippets via the Editor: placeholders expand, Tab/Shift+Tab walk, one undo step; local snippet files P1 |
| F-33 | Large file mode | P0 | > 20 MB: disable tree-sitter/LSP by default, warn once, all editing still works; > 100 MB read-only unless forced |
| F-34 | Binary file guard & resource router | P0 | `scode-app::classify()` reads ≤ 64 KiB before `open_document`; routes images/PDF/archives to registered viewers, unknown binaries to Info Card, never corrupts on save ([ARCHITECTURE-EXTENSIONS.md](../ARCHITECTURE-EXTENSIONS.md) §4) |
| F-34a | On-demand Image Viewer | P1 | 64 KiB header guard + NSH `<Image>` (≤ 24 MP / ≤ 64 MiB), `.svg` Editor + Preview toggle, explicit cache release on close ([ARCHITECTURE-EXTENSIONS.md](../ARCHITECTURE-EXTENSIONS.md) §7.1) |
| F-34b | On-demand PDF Viewer | P1 | Disposable FD-only sandboxed `scode-pdf` (`reader-core`) + `<RasterView>` (`ImageSrc::rgba`), zoom/search/select/copy/outline/Markdown export, 0 idle & ≤ 250 ms teardown ([ARCHITECTURE-EXTENSIONS.md](../ARCHITECTURE-EXTENSIONS.md) §7.2) |
| F-35 | Accessibility | P1 | Screen reader reads line/column/selection; high-contrast theme; keyboard-only complete (contract in 020 §16) |

### 5.3 Language intelligence

| ID | Feature | P | Acceptance criteria |
|---|---|---|---|
| F-40 | tree-sitter highlighting | P0 | 6 grammars; reparse ≤ 8 ms p95 for 1k-line edit; highlighter returns within NSH's supplied budget; viewport paint ≤ 2 ms p95; stale results never paint; (test: bench + trace) |
| F-41 | Language detection | P0 | By extension + shebang + filename; user override persisted per file — detect ≤5 ms/file; override persists |
| F-42 | Diagnostics | P0 | Squiggles + gutter + status counts; sorted by severity/position; publish debounce 150 ms, render batched ≤ 30 Hz (060 owns); clear on file close |
| F-43 | Completion | P0 | Trigger chars + manual; async; filter locally; accept inserts snippet correctly; ≤ 80 ms render after server response |
| F-44 | Hover | P0 | Markdown rendering (code blocks, links), dismiss on move/Esc; ≤ 100 ms |
| F-45 | Go to definition | P0 | Same-file and cross-file (LSP), opens target with cursor; back/forward history (P1) — nav ≤150 ms end-to-end |
| F-46 | References | P0 | Results panel, grouped by file, peek not required — first page ≤500 ms; 10k cap |
| F-47 | Rename | P0 | Prepare + apply, preview count, atomic undo, refuses on server error without partial edits — apply ≤300 ms; atomic undo |
| F-48 | Format | P0 | Document + range, preserves cursor when possible, one undo step — format ≤300 ms for 2k lines; one undo |
| F-49 | Code actions | P0 | Quick fix + source actions in a menu; includes organize imports when server provides — menu ≤100 ms after response |
| F-50 | Signature help | P1 | — |
| F-51 | Workspace symbols | P1 | — |
| F-52 | Semantic tokens | P2 | Deferred until perf proven |
| F-53 | Inlay hints | P2 | — |
| F-54 | Code lens | P2 | — |

### 5.4 Search and structure

| ID | Feature | P | Acceptance criteria |
|---|---|---|---|
| F-60 | Workspace text search | P0 | Literal/regex via `grep-searcher`/`grep-regex`, case/word, include/exclude globs; first results ≤1.5 s on 100k files; Esc cancels per match/file; respects ignore files |
| F-61 | Replace in files | P1 | Preview list, per-file apply, single undo per file, refuses binary |
| F-62 | Structural search (ast-grep) | P1 | Pattern + YAML rule, language picker, preview matches, rewrite preview, apply as workspace edit |
| F-63 | Outline / breadcrumbs | P1 | Symbols from tree-sitter + LSP; breadcrumbs clickable |
| F-64 | Project-wide symbol search | P2 | — |

### 5.5 Files, workspace, state

| ID | Feature | P | Acceptance criteria |
|---|---|---|---|
| F-70 | Save / save as / save all | P0 | Atomic write (temp + rename), fsync policy documented, preserves permissions; errors surfaced non-modally — save ack ≤20 ms; durable ≤100 ms for 1 MB |
| F-71 | Auto-save | P1 | afterDelay/onFocusChange, configurable, never during IME composition |
| F-72 | External change | P0 | Clean buffer reloads silently; dirty buffer shows conflict banner; deleted file marked, buffer kept until closed — banner ≤100 ms after watcher event |
| F-73 | Encoding | P0 | UTF-8 default, BOM detection, UTF-16 LE/BE read, Latin-1 fallback; re-open with encoding; lossy edits warn — detect/encode 10 MB ≤50 ms |
| F-74 | EOL | P0 | LF/CRLF detection per file; status bar toggle; mixed-EOL warning — toggle ≤16 ms; save preserves style |
| F-75 | Settings | P0 | JSONC + schema; UI for common; precedence: default < user < `.vscode` compat (read-only) < `.scode` workspace; live apply ≤ 100 ms; (test: unit precedence + headless apply) |
| F-76 | Keybindings | P0 | Defaults + user JSON; chords; conflict detection; command palette shows effective binding — conflict detection ≤10 ms; no dropped shortcuts |
| F-77 | Session restore | P0 | Tabs, cursors, scroll, panel state; restore ≤ 100 ms after window ready; corrupt state ignored gracefully |
| F-78 | Workspace trust | P0 | Untrusted folder: no third-party extension activation, no LSP spawn, no task execution until trusted; remembered per path. First-party FD-only read-only sandboxed C3 viewers are permitted ([ARCHITECTURE-EXTENSIONS.md](../ARCHITECTURE-EXTENSIONS.md) §6.3) |
| F-79 | Recent workspaces | P0 | Last 20, missing paths greyed, clearable |
| F-80 | Git status | P2 | — |
| F-81 | Terminal | P2 | — |

### 5.6 Extensions

| ID | Feature | P | Acceptance criteria |
|---|---|---|---|
| F-89 | Declarative extensions | P0 | Themes, keybindings and snippets from installed folders apply live ≤100 ms; no code execution; (test: headless load/apply) |
| F-90 | Extension manifest | P1 (M4) | `scode.json`: id, version, api range, capabilities, activation events, contributes (commands, languages, themes, keybindings) |
| F-91 | WASM host | P1 (M4) | wasmtime, WASI p2, fuel + epoch limits, memory cap, 50 ms cold-start target (proposed; S8), crash isolated (M4 process) |
| F-92 | Host API v1 | P1 (M4) | commands, status bar items, decorations, config read, document read, workspace read, diagnostics publish; all async, revision-checked |
| F-93 | Permissions | P1 (M4) | Manifest capabilities; user consent screen; per-workspace grant; revoke; no ambient fs/net |
| F-94 | Install/enable/disable | P1 | From file/Git; no restart for disable on C0/C3/C4 (first-party `.nshpkg` disable applies on restart); uninstall removes state; signature check for registry packages |
| F-95 | Optional first-party UI panels (`.nshpkg` C2-OTA) | P2 | First-party signed only (shares host VM; see [ARCHITECTURE-EXTENSIONS.md](../ARCHITECTURE-EXTENSIONS.md) §2); built-in viewers ship as C2 behind `ViewerRegistry` |
| F-96 | VS Code API compat | P2 (spike) | Report only; no commitment |

## 6. Acceptance criteria for the MVP as a whole

The MVP ships when **all** hold on macOS arm64 and Linux x86_64:

1. All P0 features above pass their acceptance criteria on both platforms.
2. The performance contract in [100-performance.md](100-performance.md) passes on reference hardware, in CI, from a clean build.
3. TLA+ models `DocSync`, `SaveWatch`, `LspSync`, `ExtRpc` pass TLC at documented bounds, and Rust property tests mirror each action.
4. A 30-minute dogfood session on a 50k-file repo produces zero crashes, zero lost edits, zero file corruption, and no idle CPU above the 0.1% hard gate (100 §2).
5. A cold install → open → type → save → rename → search loop completes without reading documentation.
6. No network calls at runtime except user-configured LSP/extension activity; verified by a socket audit.

## 7. Explicit exclusions (v1)

- Debugger, DAP, test explorer, notebook UI.
- Built-in terminal, Git UI, merge conflict editor.
- Remote development, containers, SSH FS.
- Collaboration, CRDT, shared cursors.
- AI chat/completion built in (may arrive as extensions).
- Mobile/touch editing UI; TUI (NSH supports both; we do not design for them).
- Marketplace service, ratings, auto-update of extensions by default.
- Account system, sync, telemetry.

## 8. Platform scope and requirements

| Platform | P | Baseline | Notes |
|---|---|---|---|
| macOS 14+ arm64 | P0 | AppKit backend, CoreText | Primary dev target; notarization, universal binary P1 |
| Linux x86_64 | P0 | GTK 4.14+, X11 + Wayland | CI via Xvfb + lavapipe for GPUI spike; two distro smoke tests (Debian 13, Ubuntu 24.04) |
| Windows 10 1809+ x64 | P1 (M5) | Win32 + DirectWrite | IME (TSF) requires dedicated testing |
| Web | test only | NSH web target | Screenshot/demo surface, no product support |
| iOS/Android | never | — | NSH can build them; out of scope |

## 9. Non-functional requirements

- **Startup:** no synchronous disk I/O on the UI thread; workspace scan is async and cancellable.
- **Offline:** fully functional with no network; updates are opt-in.
- **Privacy:** no telemetry, no crash upload, no identifiers; logs local and opt-in.
- **Determinism:** same input state restores same UI; sort orders stable.
- **Internationalization:** UI strings externalized from day one; English ships first, RTL layout P2.
- **File safety:** never truncate on failed save; keep one backup per save in app data until next successful save.
- **Power:** no timers faster than 1 Hz while idle; no polling watchers.

## 10. Success metrics (post-launch)

| Metric | Target | Instrumentation |
|---|---|---|
| Time to first keystroke (self-reported) | p50 ≤ 250 ms | opt-in local benchmark command, not telemetry |
| Crash-free sessions | ≥ 99.9% | local crash counter shown to user; no upload |
| 7-day retention (invited beta) | ≥ 40% | manual survey |
| Issue: "slow/lag" per 100 users | < 2 | issue tracker labels |
| Perf contract pass rate in CI | 100% of releases | CI |

## 11. Open questions

1. Editor substrate (NSH built-in) — approved in ADR-0001; reopen only if spike S4 fails ([080-ui-nsh.md](080-ui-nsh.md)).
2. Whether to bundle LSP recipes or show a one-click installer — decided by M2 UX test.
3. SQLite vs JSON for search index — only if quick-open index exceeds 50 MB ([ADR-0008](../adr/0008-state-storage.md)).
4. Windows IME approach — TSF vs NSH composition events; spike at M5.
