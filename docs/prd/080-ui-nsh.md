# 080 — NSH app architecture, TSX UI and spikes

| | |
|---|---|
| Status | Draft |
| Depends on | [040](040-editor-substrate.md), [research/nsh-integration.md](../../research/nsh-integration.md), [ADR-0009](../adr/0009-desktop-backend.md) |
| Owns | App composition, TSX modules, Editor wiring, spikes, platform behaviour |
| Last updated | 2026-12-14 |

## 1. Shape

`nsh.json` **mixed** app:

- TSX in `src/` for workbench chrome and interactions.
- NSH built-in `nsh/base` components: `Editor`, `DockArea`, `TitleBar`, `Menu`, `Overlay`, `List`,
  `TextView` (hover markdown), `Scroll`, `Input`, `Tooltip`.
- One nshm crate in `ext/scode-native` exposing LSP, workspace, search, index, settings, extensions
  to TSX with typed signatures and doc comments.
- Pure Rust cores in `crates/` (see [project-structure.md](../project-structure.md)).

```text
App.tsx                      mount(<Window id="main"><Workbench/></Window>)  (repo root)
src/
├─ workbench/
│  ├─ Workbench.tsx           DockArea shell, activity rail, sidebar, panel, status
│  ├─ TitleBar.tsx            custom title bar + menus (macOS hidden style)
│  ├─ keymap.ts               keymap.bind tables + command ids
│  └─ commands.ts             command registry -> palette + menus + keybindings
├─ editor/
│  ├─ EditorTab.tsx           <Editor> wrapper: echoing controlled value, events, diagnostics
│  ├─ findBar.tsx             find/replace UI driving Editor search props/ref
│  ├─ completion.tsx          completion request wiring
│  ├─ hover.tsx               Overlay + TextView markdown
│  ├─ rename.tsx              inline overlay input for LSP rename
│  └─ decorations.ts          diagnostics/search/extension decorations
├─ explorer/Tree.tsx          List-based tree, file ops, reveal
├─ search/Panel.tsx           workspace search (grep-searcher) results
├─ palette/CommandPalette.tsx fuzzy commands + files
├─ settings/Settings.tsx      schema-driven form + JSON editor
├─ problems/Panel.tsx         diagnostics list
├─ status/StatusBar.tsx       language, cursor, encoding, LSP, diagnostics
├─ pro/registry.ts            extension UI slots (stub replaced by nshpkg)
└─ theme/tokens.ts            theme JSON -> NSH classes/styles
```

## 2. Workbench composition

- **Window:** system title bar by default; `titleBar={{style:"hidden"}}` + `TitleBar` only if the
  native fullscreen/traffic-light behaviour tests pass on macOS/Linux. v1 ships the native title bar
  everywhere to avoid platform edge cases; custom chrome is a P1 polish.
- **DockArea** owns editor groups, tabs, drag/drop, resize and layout persistence. Use
  `ResizablePanelGroup` for the sidebar/editor/panel split where docks are overkill.
- **Sidebar:** activity rail (44 px) + panel (240–360 px). Panels: Explorer, Search, Extensions,
  Settings. State is a signal per panel; only the active panel mounts content.
- **Editor group:** tab strip (36 px) + `Editor` or viewer surface (flex-1). Viewer tabs **unmount bitmaps immediately when hidden** and stop their C3 service after 30 s ([ARCHITECTURE-EXTENSIONS.md](../ARCHITECTURE-EXTENSIONS.md) §6.1). DockArea keeps every code tab's Editor mounted
  (hidden), so memory scales with open tabs × buffer. Keep them for undo in v1, but cap large-file
  tabs (≤3 files >10 MB open at once) and measure RSS/tab in S4. Do not silently evict; if the
  budget is missed, the fallback is upstream serializable undo/snapshot (U5).
- **Panel:** problems/output/search results, collapsible, 30% max height.
- **Status bar:** 24 px, items are buttons (language picker, cursor, encoding, EOL, LSP state,
  diagnostics counts, extension status).
- **Overlays:** command palette (centered), completion (anchored by bounds from Editor), hover,
  context menu, rename input, toasts. One overlay stack with Esc handling.
- **Component sources:** Dock, StatusBar and Editor styling come from `nsh-base` (no look of its
  own). `nsh-longbridge` (Apache-2.0) has Tree/Command/Resizable/ScrollArea patterns but no Dock,
  StatusBar or Editor; adopt its conventions now and consider a pinned dependency only after S9.
- **i18n:** `rust-i18n = "4"` (MIT) for Rust strings + a scode-owned reactive locale signal for
  TSX; `rust_i18n::set_locale` is called only from that store.
- **Minimap (P2):** first cut uses NSH Canvas + the Editor overview ruler; `SuperNSH/starter`'s
  `Density`/`Projection` minimap math is the reference. `nsh-skia`/`nsh-webgpu` need a post-M1 ADR
  with a size/platform budget before adoption.

## 3. Editor integration rules

1. **Echoing controlled by default:** `value={text()}` fed straight back from `onChange`; this
   drains the Editor's unechoed buffer (ADR-0002). Uncontrolled only after U1(a) or for read-only
   mode with a measured cap. Await every value-returning ref method (`value`, `selections`, …).
2. **One Editor per tab**, language set at open; language change re-creates or updates props.
3. **Never re-render Editor on every keystroke.** Only props that change (diagnostics batch,
   decorations batch, theme, font) may update; text lives inside the component.
4. **Diagnostics/decorations batched** at ≤ 30 Hz; unchanged ids are diffed before passing.
5. **Completion/inline/definition** carry Editor request ids: call `present*` once per id and
   `hide*` only when superseding the current id; the Editor drops stale answers itself. Hover and
   code action have no id — cancel the LSP token only.
6. **Find** uses Editor's `search` prop + `replaceAll`; the find bar is app-drawn and focused with
   `Input`, not a native search widget.
7. **Scroll restore** uses `scrollOffset()`/`setScrollOffset()` + cursor from `selections()`;
   persisted per tab.
8. **Fonts** set via `fontFamily/fontSize/lineHeight` props (measured by Editor), not CSS classes.
   Zoom drives these three values from a signal.

## 4. State and data flow

- Signals for UI state; one store module per domain (workspace, tabs, search, LSP status).
- Commands: a single registry with `{id, title, category, keybinding, enabled(), run()}`; the palette,
  menus and keymap all read it. Command execution never throws into the render tree; failures toast.
- Rust calls: sync only for <1 ms reads (settings, status); everything else async with a loading
  state and cancellation.
- Events from Rust (diagnostics, index ready, watcher batch) update signals in batches; avoid one
  signal write per item (use `batch` if available, else queue + flush on frame).
- No global mutable singletons outside stores; tests reset stores via a test harness.

## 5. Theming and typography

- Tokens ~40: background, surface, elevated, border, text, muted, accent, danger, warning, success,
  focus, selection, plus 12 syntax classes; both light and dark.
- Theme JSON maps tokens to colors; generated NSH classes for common combinations; per-part styles
  for Editor (gutter, active line, selection, find matches, diagnostics).
- Fonts: bundled JetBrains Mono (SIL OFL) for editor, system UI font; size 13/20 default; zoom
  80–200%; no ligatures in v1 (Editor support unclear).
- Contrast: AA for UI, AAA target for editor; high-contrast theme P1.
- Motion: 120 ms ease-out, respects reduced motion; no animated cursor blink beyond platform default.

## 6. Platform behaviour matrix (what we rely on)

### 6.1 Backend choice (ADR-0009)

`nsh-perf-bench` (Linux, GTK vs GPUI Fast) measured native GTK at 73–78% CPU for 20k updates/s vs
~27% on GPUI, 40–52% vs ~15% for 1k animated boxes, and 22 ms vs ~5 ms to switch into a 150-row
list. Pango text measurement is ~67% of native engine-thread samples; GTK keeps one widget per
node. The provisional decision is **GPUI Fast on Linux/Windows, AppKit still the macOS candidate**
until S1/S4 measure it. Report every number per backend; never mix GTK and GPUI.

| Concern | macOS (AppKit) | Linux (GTK 4) | Windows (Win32) |
|---|---|---|---|
| Editor/IME | Native input at caret; CoreText | Pango; IBus/fcitx composition | DirectWrite + TSF |
| Menus | System menu bar via `Menu.setApplicationMenu` (capability `application`) | In-window MenuBar | In-window MenuBar |
| File dialogs | NSH picker | portal/GTK | Win32 picker |
| Title bar | native by default; custom P1 | native; custom P1 | native; custom P1 |
| Tabs drag/drop | DockArea | DockArea | DockArea |
| Open files from OS | `fileTypes` + `singleInstance` | same | same |
| Screenshots in tests | real platform | real platform / Xvfb | real platform |
| GPU backend | Metal | Vulkan (GPUI) / GTK | D3D12 (GPUI) / Win32 |

Unknowns to test (S1/S5): AltGr and dead keys on Linux/Windows, IME candidate window placement,
drag/drop from Finder/Explorer, multi-monitor scaling, native menu accelerators vs `keymap`.

## 7. Spike plan (each is a test, not an opinion)

| # | Spike | Method | Exit criterion |
|---|---|---|---|
| S1 | Editor + backend on macOS/Linux | Mixed app on native and GPUI: type/select/multi-caret/fold/wrap/find; 20k diagnostic updates; 1k-row tree mount; tab switch; log CPU/frame/IME/a11y | Core parity; backend chosen per OS by measured CPU + input/a11y, not assumption |
| S1w | Editor on Windows (M5) | Same checklist on Windows x64, TSF IME | Parity or a documented M5 blocker |
| S2 | IME deep-dive | Pinyin/kana/dead keys; composition cancel/commit; focus loss; Linux emptied-sink retype | No loss/duplication; undo groups sane; document any app-visible gaps |
| S3 | LSP round-trip | Mock server + rust-analyzer/tsserver: diagnostics, completion, hover, definition, rename, format, code actions | Correct UTF-16 positions; stale ids dropped; ≤ budgets |
| S4 | Scale/perf | 10k/100k/200k fixtures; native vs GPUI; controlled vs uncontrolled; `workCounts()`, `--trace --fps`; nsh-base 200k benches | p95 keystroke→paint ≤ 16 ms @10k; ≤ 25 ms @100k large mode; mount/filter within 100 §2 |
| S5 | Shell surfaces | DockArea save/restore, terminal P2, menus, palette, file open from OS, second instance | Layout survives restart; shortcuts fire; file-open handoff works on Win/Linux |
| S6 | Accessibility/keyboard-only | Full session keyboard-only; screen reader smoke (label/focus/announcements) | No mouse-required core flow; gaps logged with upstream issues |
| S7 | Headless/CI | `nsh test` headless + `--target tui` Cell snapshots + `xvfb-run -a --target linux` | Green on display-less Linux; screenshots only on real-platform jobs |
| S8 | Extension sandbox | Signed `.nshpkg` panel + WASM extension under lowered limits/grants | Refusals correct; cannot exceed grants; host keeps frame budget |
| S9 | Component coexistence | `nsh-longbridge` Tree/Command/menus beside a stock Editor, one theme file | No color literals; theme drives both; no frame regression |

S1–S4 run at M1; S5–S7 at M2; S8 at M4.

## 8. Testing surfaces (verified)

- `nsh test`: headless engine per test file; approximate text engine; 390×844 default viewport;
  selectors `id:`/`label:`/`text:`/`role:`; steps press/type/scroll/hover/paste/keyboard/drag/drop/
  wait; queries `texts()`, `value()`, `layout()`, `workCounts()`, `accessibility()`; capabilities
  enforced headless.
- `nsh test --target tui` gives deterministic Cell JSON snapshots (CI-friendly).
- `xvfb-run -a nsh test --target linux` runs real GTK without a display.
- Screenshots (PNG) only on real platform jobs; use sparingly (macOS CI or a self-hosted runner).
- Perf guard: assert on `--trace` op counts and `workCounts()`, not wall times; wall times in the
  dedicated perf job.

## 9. Packaging and updates

- `nsh package --target macos|linux|windows`, signed/notarized in CI; `updater` manifest signed and
  hosted as a release asset (no accounts). Update checks are **off by default** (110 §7).
- Capabilities: **Amended ([ARCHITECTURE-EXTENSIONS.md](../ARCHITECTURE-EXTENSIONS.md) §9 #69):** declare minimal explicit `capabilities` in `nsh.json` from commit 1 (never omit them, avoiding ambient network access). `.nshpkg` shares the app VM and is strictly first-party only.
- Single instance + `fileTypes` for "Open with scode" and CLI file args.

## 10. Performance rules for the UI

1. Hot trees (gutter, status, file tree rows) are Rust components or flat bindings; avoid
   `.map()` rebuilds — use `<Each>`/`List`.
2. Batch signal writes; never write per item in a loop without batching.
3. Keep visible node count < 1,500; virtualize lists and trees.
4. No layout reads in render loops; cache measured bounds; Editor provides `caretBounds`/`rangeBounds`
   for overlays.
5. Animate only transform/opacity; no blur/backdrop filters (GPUI backend differences).
6. Diagnostics/decorations updates at ≤ 30 Hz; coalesce.
7. Do not re-create Editor instances on theme change; update style props.

## 11. Risks

| Risk | Test | Mitigation |
|---|---|---|
| Editor lacks composition events | S2 | Native composition rendering; defer auto-save; upstream ask |
| Whole-value onChange cost | S4 | Echoing controlled + upstream U1(a)/(b); no uncontrolled default |
| DockArea restore bugs | S5 | Feature-flag custom chrome; fall back to simple split layout |
| GPUI parity gaps (AccessKit, IME, menus) | S1 | Native fallback; gate the backend on input/a11y, not CPU alone |
| Native backend per-node cost | S1/S4 | GPUI Fast candidate; virtualize every list; cap mounted widgets |
| Linux GTK 4.14 availability | CI | Target Debian 13/Ubuntu 24.04; document requirement |
| Menu/keybinding conflicts | S5 | One command registry; test accelerators per platform |

## 12. Acceptance criteria

1. Mixed app builds and runs via `nsh run --target macos|linux` and packages with `nsh package`.
2. Workbench layout restores across restarts; tabs, cursors, scroll and panel sizes survive.
3. Editor integration passes S1–S4 exit criteria with recorded numbers.
4. Headless test suite is green on a display-less Linux runner.
5. No UI operation blocks the frame > 16 ms at 10k lines (perf harness).
6. Keyboard-only core flows pass; a11y gaps are documented.
7. App runs offline; no network calls at startup (socket audit).
