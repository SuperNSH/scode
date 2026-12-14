# Track C — NSH integration research

- Status: research note for the scode PRD; not a spec. No app code changed.
- Owner: Track C worker (brief `research/briefs/C-nsh-integration.md`).
- Last updated: 2026-12-14.
- Depends on: `nsh` 0.9.0 on this machine; https://nsh.dev/llms.txt and the pages it lists.

## Method, evidence legend, and discrepancies found

Legend: **[verified]** = read from a file/help output on this machine. **[docs]** = read at nsh.dev (`.md` page
fetched 2026-12-14). **[assumed]** = inference, not checked.

Inputs actually used:

- [verified] `~/.local/bin/nsh` -> `~/.nsh/bin/nsh`; `nsh --version` = `nsh 0.9.0 (24aaed6)`. All subcommand `--help`
  read: `init build test check dev package run keygen add remove update component update-manifest certify publish
  symbolicate verify revoke upgrade`.
- [verified] `nsh component list`: `android`, `android-symbols`, `web`, `linux-linker`, `gpui`, `tui` all **not
  installed** on this machine. Only the Linux runtime is present (`~/.nsh/runtime/linux/nsh-linux-host`,
  `nsh-linux-app`). GPUI/web/TUI behaviour below is therefore [docs], not locally run.
- [docs] `https://nsh.dev/llms.txt`, then the brief's pages (`goals`, `project-structure`, `nshm`, `rust`, `platforms`,
  `gpui`, `cli`, `web`, `tui`, `testing-and-trace`) plus, as the index lists them: `canvas`, `text`,
  `forms-and-keyboard`, `lists`, `scrolling`, `accessibility`, `architecture`, `comparison`, `performance`,
  `performance-report`, `sandbox-and-capabilities`, `signed-packages`, `nshpkg`, `ota-updates`, `app-updates`,
  `packaging` (headings), `dev-server-and-debugging`, `native-components`, `fonts`, `reactivity`, and Elements pages
  for `editor`, `canvas`, `shader`, `text`, `input`, `list`, `scroll`, `keyboard`, `text-selection` (headings),
  `dock`, `terminal`, `menu`.
- [verified] **Brief discrepancy 1:** `~/nsh/skia`, `~/nsh/webgpu`, `~/nsh/widgets` do not exist here. `ls ~/nsh` shows
  only `scode/`. Substituted with the published 0.9.0 crates in
  `~/.cargo/registry/src/index.crates.io-*/nsh-{base,core,engine,macros,platform-tui,tui-host}-0.9.0/` and
  `~/.nsh/README.md`. No other nsh checkout was found under `/home/thragg` (maxdepth 4).
- [verified] **Brief discrepancy 2 (Skia):** searching the fetched docs and the six nsh 0.9.0 crate sources for
  `ParagraphBuilder|FontMgr|skia` finds no Skia paragraph/text API. The only hits are `tiny_skia`/`tiny-skia-path` via
  `resvg` inside `nsh-core`'s SVG rasteriser (`src/svg/mod.rs`, `src/image.rs:548`). There is no evidenced public Skia
  canvas in NSH 0.9.0.
- [verified] Scratch app: `cd /tmp && nsh init scratch --template mixed` succeeded, creating `App.tsx`, `App.test.tsx`,
  `tsconfig.json`, `nsh.json`, `ext/scratch-native/{Cargo.toml,src/lib.rs}`, `.nsh/types/nsh/*.d.ts` (incl.
  `base.d.ts`, 6,967 lines), `.nsh/tsconfig.json`. Inspected all of those. Then `nsh check` (with `~/.cargo/bin` on
  PATH) printed `checked scratch-native (59.1s)` and **failed**: `No space left on device (os error 28)` building the
  `nsh-base` rlib archive (`/tmp` is a 5.9 GB tmpfs at 99%). `.nsh/types/scratch-native.d.ts` was **not** generated.
  Per the brief the scratch app was deleted (`rm -rf /tmp/scratch`, ~975 MB of `target/`). Own-crate declaration
  generation is therefore [docs]-verified only, not end-to-end here.
- [verified] Headline discovery that changes Q2: `nsh/base` ships a built-in **`Editor`** component (code editor) and
  `nsh-base` 0.9.0 has an `editor/` source tree (`buffer.rs` rope, `layout.rs`, `highlight.rs`, `completion.rs`,
  `keymap.rs`, `bench.rs`, ...). `src/editor/mod.rs`: "the port of GPUI Kit's `Editor` to NSH's primitives ... draws
  its text itself, as texts of display rows ... typed text and input methods through a native text input kept at the
  primary caret". The brief's options (a)-(e) are all assessed against it in S2.

Question map: Q1 composition -> S3.1; Q2 surfaces -> S2.1; Q3 input -> S1.3 + S5; Q4 layout/scrolling/units -> S1.4;
Q5 testing -> S2.3 + S4 (R10); Q6 packaging/capabilities/nshpkg -> S1.5 + S3.4; Q7 performance -> S1.6; Q8 gaps -> S4.

## 1. Verified capability matrix per platform

### 1.1 Platforms, backends, text engines [docs: docs/platforms.md, ~/.nsh/README.md]

| Platform | Backend; text | Runs on | Dev (`nsh run --target`) | Package (`nsh package --target`) |
|---|---|---|---|---|
| iOS | UIKit; CoreText | iOS 15.0+, device + simulator | `ios` (simulator) | signed `.ipa`; `.app` for simulator |
| Android | Android views; `StaticLayout` | Android 8 / API 26+; `arm64-v8a`, `armeabi-v7a`, `x86_64` | `android` (device/emulator) | signed `.apk`; `.aab` via `--format aab` |
| macOS | AppKit + Core Animation; CoreText | macOS 14+ | `macos` (default on macOS) | ad hoc signed `.app`; `--format pkg` = Mac App Store installer |
| Windows | Win32 windows, Direct2D; DirectWrite | Windows 10 1809+, 11 | `windows` (default on Windows) | dir + `.zip`; `--format msix` for Microsoft Store |
| Linux | GTK 4; Pango | GTK 4.14+ | `linux` (default here) | dir + `.tar.gz`; `--format appimage\|flatpak\|deb\|rpm` |
| GPUI | GPUI (GPUI Fast); GPUI text system | macOS, Windows; Linux needs Vulkan | `gpui` (1200x800 window) | inside the embedding GPUI app; standalone uses OS target above |
| Web | HTML/CSS; browser fonts | modern browsers | `web` (dev server page) | static site (`index.html` + content-named files) |
| TUI | ratatui on terminal Cell grid; terminal font | terminals on macOS/Windows/Linux | `tui` (this terminal) | dir + `.tar.gz` with terminal host as executable |
| Catalyst | iOS backend in iPhone-sized window (dev only) | macOS | `catalyst` | n/a (dev host only) |

Embedding [docs: docs/platforms.md]: macOS/Windows/Linux/GPUI/iOS/TUI embed via Rust
`AppView` (`nsh-platform-*` crate, a Rust root or TSX bundle); iOS also `NshAppView`
(Swift, `NativeShell.xcframework`), Android `NshView` (Java/Kotlin, `nsh.aar`), web
`createPlayer` (JS) or iframe. One engine per view; several views per app allowed.
Desktop packaging must happen on that OS ("package a Mac app on a Mac...") [docs]. Unsupported calls no-op with one
logged warning per kind, e.g. Share sheet: macOS/web yes, Windows/Linux/GPUI no; WebView `evaluate`: macOS only [docs:
docs/platforms.md table].

### 1.2 Editor-relevant capability matrix

`Editor` is `nsh/base` [docs: elements/editor.md]; `nsh-base` default features include
`editor` (ropey, imara-diff, unicode-linebreak...) [verified: nsh-base-0.9.0/Cargo.toml.orig],
and platform crates turn `editor` on by default [docs: project-structure "Leaving parts out"]. Per-platform Editor
behaviour was **not** run here except as documented; treat cells as [docs].

| Surface concern | iOS | Android | macOS | Windows | Linux | GPUI | Web | TUI |
|---|---|---|---|---|---|---|---|---|
| Native `Editor` (multi-caret, fold, wrap, find) | documented | documented | documented | documented | documented | spike (S1) | documented (hover etc.) | documented (row = 1 Cell) |
| IME: typing via platform input, composition shown in-row | documented | documented | documented | documented | documented | documented (GPUI input-method events) | documented | composes in terminal emulator, committed text enters |
| IME event to app (`onCompositionChange`) | Input only; **Editor: none documented** | same | same | same | same | same | same | n/a |
| Selection: fling handles (touch) / drag, word, line, block | touch handles documented | touch handles documented | Alt+Shift block select documented | documented | documented (+Ctrl+Alt) | same logic as Windows backend [docs] | documented | grapheme drag select |
| Accessibility for Editor | `accessibilityLabel`; focus = text input's | same | same | same | same | AccessKit; custom actions not passed yet [docs] | ARIA via props | keyboard-first; text services limited |
| Canvas (HTML Canvas2D subset, replayed natively) | CoreGraphics | `android.graphics.Canvas` | CoreGraphics | native replay | native replay | canvas text **approximated** [docs] | browser canvas | Cell drawing |
| Shader (WGSL `shade(uv)->vec4f`) | wgpu/Metal | wgpu | wgpu/Metal | wgpu/D3D12 | wgpu/Vulkan | wgpu | translated to GLSL/WebGL2 | `shadersAvailable()` false |
| Screenshot in tests | real platform only | real platform only | real platform only | real platform only | real platform only | real platform only | headless Chrome | Cell JSON (headless OK) |

Text shaping quality [docs: architecture, elements/text, docs/web "Limits", docs/tui]: paragraphs are laid out **once,
on the engine thread**, with the platform engine above and cached by content+width; the main thread only draws. Web is
the weakest: line breaking is a UAX #14 subset (spaces, CJK, hyphens, CJK open/close punctuation rules), no
hyphenation, UAX #9 levels resolved per paragraph. TUI: one row per line in the terminal font at any size, wide chars
= 2 Cells, grapheme clusters kept whole. `Editor` specifically: code/Latin wraps at spaces (`->`, paths stay whole);
CJK wraps per Unicode line-breaking, never before closing punctuation or after opening punctuation [docs:
elements/editor.md].

### 1.3 Input model — exact APIs (Q3)

All [docs] unless marked [verified: scratch `.nsh/types`]. `mod` = Command on macOS/iOS, Control elsewhere (in a
browser: Command in Safari/Chrome on a Mac, Control elsewhere).

- **App shortcuts:** `keymap.bind(keystroke, handler, options?)`, `keymap.bind(recordOfKeystrokes)`,
  `keymap.load(table)`, `keymap.onAction(name, handler)`, `keymap.label(keystroke)` [verified:
  `.nsh/types/nsh/index.d.ts` `Keymap` interface]. Options include `when: "always"|"notEditing"`, `repeat`,
  `passThrough` [verified: `KeyBindingOptions`]; the Editor page documents `overFocused: true` to beat an `Editor`'s
  own binding while focused. Bindings throw on reserved platform keystrokes (Cmd+Q/H/M, Ctrl+Cmd+F on Apple; Ctrl+Q,
  Alt+F4, F11 elsewhere) [verified: index.d.ts doc comment].
- **Named actions:** `keymap.bind("mod+shift+r", "editor::Rename", { context: "Editor" })`; contexts are focus-chain
  predicates (`"Editor && !read_only"`) [verified: index.d.ts].
- **Raw keys on custom views:** `onKeyDown`/`onKeyUp` (Rust `on_key_down/on_key_up`) with `KeyEvent { key, code,
  modifiers, repeat, defaultPrevented, timestamp, cancelled }`. `code` is `""` when the source has no physical
  identity (GPUI logical events, TUI, synthetic input) and is never guessed from `key`. Events bubble to enabled
  listening ancestors in the same window; losing focus/`lifecycle()` leaving `"active"`/mobile press-cancellation
  clears held state and invents no key-up [docs: elements/keyboard.md].
- **Capture:** `captureKeys={"none"|"all"|"text"|["mod+k","escape"]}` (Rust `capture_keys(KeyCapture::...)`), parsed
  once into canonical keymap keystrokes; `defaultPrevented` reports the mounted policy, listeners cannot veto (main
  thread never waits for JS). `captureKeys="text"` routes typing into the first enabled `Input` — **Linux and macOS
  only today**, others treat as `"none"` [docs].
- **Text fields own their keys:** an `Input`'s platform applies editing keys + IME natively; ancestor
  `onKeyDown`/`captureKeys` cannot intercept typing/caret/selection/edit commands. Use `onKeyPress` (payload `{key}`:
  typed text | `"Backspace"` | `"Enter"`), `onChange`, `onSubmit` [docs: docs/forms-and-keyboard.md "Hardware keys and
  the input"].
- **IME composition (Input):** `onCompositionChange` -> `{ composing: bool, text }`; committed text reaches `onChange`
  before the composition-end event. On iOS/Android/macOS/ web `onChange` also reports composing text; on
  Windows/Linux/GPUI only committed text. A controlled `value` set during composition is deferred until it ends;
  `ref.commitComposition()` ends it now [docs]. `Editor` shows composition in place with its own `composition` part
  (underlined) but documents **no** composition event/prop (S4 R3).
- **Clipboard:** module `Clipboard` from `nsh`: `writeText(text): Promise<ClipboardWrite>`, `write(item)`, `readImage()`
  [verified: index.d.ts `ClipboardModule`]; capability `"clipboard": true` required only when `capabilities` is
  declared at all (S1.5). Paste into `Input`: `onPaste` -> `{ text, html, files, tooLarge, uris }` fires **before**
  insertion; `pasteBehavior="report"` lets the app rewrite via `ref.insertText(text)`; `pasteMaxSize` (bytes) caps
  files read. **Gap:** `insertText` does nothing yet on GPUI (logs a warning) [docs: forms-and-keyboard]. `Editor`
  built-in commands `copy/cut/paste` always exist; copy/cut with no selection takes whole caret lines, pastes back as
  whole lines.
- **Drag and drop:** `onFileDrop` on a view (or nearest listening ancestor) receives `{ uris: file: URLs, links: web
  links }`; test driver `app.dropFiles(selector, uris)` is "Desktops, headless, on Linux and macOS for now" [docs:
  testing]. `DockArea` owns internal tab drag/drop with preview (`renderDragPreview`, `renderDropIndicator`) [docs:
  elements/dock.md]. No general HTML5-style drag payload API was found in the pages read.
- **Menus:** `nsh/base` `Menu`, `ContextMenu`, `MenuItem`, `MenuSeparator`, `Submenu`, `MenuBar`, `MenuButton` (system
  menu) [docs: elements/menu.md]; desktop application menu via `Menu.setApplicationMenu` needs capability
  `application` [docs: sandbox]. `Editor` reports `onContextMenu({position, x, y, selection?})`; the app shows its own
  `Menu`/`Overlay`. Popup on desktop/tablet-regular-width, sheet on phones.
- **Editor keys** are extensive and documented per platform (move/select by word, subword, paragraph; multi-caret
  `mod+d`, `mod+shift+l`, Alt-click, add-caret above/below; line move/duplicate/delete; indent/outdent; toggle
  comment/block comment; fold; find next/prev; `f12` definition, `mod+.` code actions) plus Cocoa text keys on
  macOS/iOS [docs: elements/editor.md "Keys" table]. App bindings can call `editor.run(command)`.

### 1.4 Layout, scrolling, units, zoom/font scaling (Q4)

- **Units are points everywhere:** TS numbers and Rust `px(..)`/`Points` are points; `pixelRatio()` gives px-per-point
  (web: `devicePixelRatio`, changes with zoom/screen); canvas coordinates are points, origin top-left [docs:
  elements/canvas.md].
- **`List`:** virtualised/recycling native rows; only rows near the viewport are created; "a list of a million items
  costs about as much as a list of thirty" [docs: docs/lists.md]. Props: `each`, `estimatedItemSize` (default 50pt),
  `numColumns`, `stickyHeaderIndices`, `inverted`, `viewport="parent"`, `onLoadMore(atStart)`,
  `onViewableItemsChange`. Refs: `scrollToIndex({index, animated?, viewPosition?, viewOffset?})`,
  `scrollToOffset({offset, animated?})`, `scrollToEnd`, `measureScrollPosition()` -> `{index, offset}` for restoring a
  reading position across data changes [docs].
- **`Scroll`:** `contentOffset {x?, y?}`, events `onScroll {offset, contentSize, size, zoomScale}`, ref `scrollTo({x?,
  y?, animated?})`, `zoomTo({scale, x?, y?, animated?})`; zoom via `minimumZoomScale`/`maximumZoomScale` (> min
  enables pinch; `zoomScale` prop, `bouncesZoom`, `zoomable`, `centerContent`). Lists keep scale 1. Text/canvas redraw
  at zoomed resolution when zoom ends (iOS) [docs: elements/scroll.md].
- **`Editor` scrolling is internal, not a `Scroll`:** `scrollToLine(line)`, `revealPosition(position, center)`,
  `goToLine(line)`, `scrollOffset(): Promise<Point>`, `setScrollOffset({x,y})`, `visibleRange()`, `onScroll({offset,
  contentSize, size})`, `scrollBeyondLastLine` (bool = up to a screen | false | row count), `cursorSurroundingLines`
  (default 1), `scrollbarInset`, `minRows`/`maxRows` auto-grow. Dragging a selection past an edge auto-scrolls, faster
  farther out [docs].
- **Zoom/font scaling:** system `fontScale()` scales text (Editor rows grow with it); Editor font is set by measured
  props `fontFamily` (default theme `font-mono`), `fontSize` (default 13pt), `lineHeight` (default 20pt) — set fonts
  here, not via `class`/`style`, because the editor measures in them. No Editor pinch-zoom prop was found in the props
  table read; IDE zoom = drive `fontSize` (and `lineHeight`) from a signal, optionally re-measuring via decorations'
  `fontSize` (rows grow proportionally) [docs: elements/editor.md "Fonts"]. Status: [assumed] acceptable, spike S4.
- **TUI geometry:** core layout is in points; the terminal maps them to Cells at **8x16 points per Cell by default**.
  Override in `nsh.json` `"tui": { "pointsPerCell": "10x20" }` or per run `--points-per-cell WxH` [docs: docs/tui.md;
  verified: `nsh run --help`]. Frames are whole Cells; gaps/padding quantise (row gap 1 column from 24pt; vertical
  padding a row from 24pt; borders 1 Cell). Editor rows are one Cell each in a terminal regardless of `lineHeight`
  [docs].

### 1.5 Packaging, signing, updates, capabilities, sandbox (Q6)

- **Package:** `nsh package --target <t>` [verified: `nsh package --help`]: `ios` signed `.ipa` (unsigned `.app` without
  `--sign`), `ios-simulator` ad-hoc `.app`, `android` signed `.apk` (`--format aab` for Play), `linux` dir+`.tar.gz`
  (`appimage|flatpak|deb|rpm`), `macos` signed/ad-hoc `.app` (`pkg` needs `--sign/--profile/--installer-sign`),
  `windows` dir+`.zip` (`msix` needs `--sign cert.pfx`), `web` static site, `tui` dir+tarball. Flags:
  `--name/--id/--app-version/--build/--icon/--sign/--profile/--keystore/--abi/--arch/--asset-url/--shared-runtime`
  (web). Desktop targets build on their own OS (S1.1).
- **Self-update:** `nsh.json` `"updater": { "github": "owner/repo" }` or `{ "url": "https://.../latest.json",
  "publicKey": "..." }`, plus `"packages": { "roots": [...] }` for OTA [docs: project-structure]. `nsh
  update-manifest` writes signed `latest.json` from `nsh package` archives, with `--notes`, `--link ios=/android=`,
  `--previous` patches, `--base-url`. Runtime API `nsh/updater`: `checkForUpdate`, `downloadUpdate`,
  `installAndRestart`, `installOnQuit` [docs].
- **Signed packages (`.nshpkg`):** [verified: `nsh keygen/certify/publish/verify/revoke` help; docs: signed-packages.md]
  Two-level keys: offline **root** (`nsh keygen keys/root` -> `.secret`/`.pub`) certifies **release** keys (`nsh
  certify --root --key --apps 'com.example.*' --days 365 -o release.cert`); `nsh publish App.tsx --key release.secret
  --cert release.cert` emits `.nsh/out/<id>-<build>.nshpkg` (header: id/name/version/build/capabilities/minRuntime/
  signing time/cert/file SHA-256 table + Ed25519 signature). `--min-runtime`, `--source-map package|file|none`,
  `--strip-debug`, build number **must grow** (rollback protection). `nsh verify <pkg> --root <pub>... --revocations
  <list>`; `nsh revoke --root --out` with `--extend/--sequence/--key/--package`. Bytecode loads only from
  system-signed resources, the dev server, or verified packages (QuickJS does not validate bytecode) [docs].
- **nshpkg = TSX-only:** a package carries JS/TSX + source map + imported assets + declared capabilities. **Never Rust**
  (app crate/`ext/` nshm ship with app builds), never newer runtime, icon/schemes/permissions/platform keys, never
  more capabilities than the host app declares. Signed, **not encrypted** [docs: docs/nshpkg.md]. Extension pattern
  documented there: public app exposes registries (`registerTool(tool)` signal list, stub `src/pro/index.tsx`),
  private package replaces the stub — "about ten such points: pages in editor tabs, Tools menu entries, a slot in the
  editor header..." That is the template for scode extensions (S3.4).
- **Sandbox limits** (embedded VM per view; a standalone own app has none except the 4096 KB stack -> catchable
  `RangeError`) [docs: sandbox]:

  | Limit (embedded default) | Value | On breach | |---|---|---| | JS heap | 256 MB | VM stops | | Interpreter stack |
4096 KB (also max) | `RangeError` | | Bundle evaluation | 10 s | cut off | | Any other JS call | **2 s per call** (per
event/timer/frame, not cumulative) | exception, VM continues |
| Nodes kept | 200,000 | VM stops | | Queued changes | 8,000,000 values | VM stops | | Canvas ops
per drawing | 1,000,000 | VM stops |

  Also in every app: native-read arrays <= 2^20 items; children/style nesting <= 64 deep; view nesting <= 1024
(stopped). Release hardening: `eval`/`Function` removed, shared prototypes frozen (dev-server builds exempt) [docs].
Rehearse with `nsh run --limits memory=128MB,call=500ms` [verified: `nsh run/dev --help`].
- **Capabilities:** no `"capabilities"` key = may do everything (standalone app). With the key: deny-by-default, only
  what is listed; unreadable key grants nothing (build warns). Host-app grant = intersection (both must allow);
  applies from next load. Keys include `network
  {hosts,http:[{host,methods,schemes,port,paths,pathPrefixes}],sockets}`, `webview`, `statusBar`, `clipboard`,
  `picker`, `share`, `speech`, `audio`, `mediaLibrary`, `notifications`, `application`, `homeDir`, `openUrl
  {schemes}`, `windows {kinds,max,overlay}`, `host: [names/prefixes]`, `fs`, `process` (refusals: `ERR_ACCESS_DENIED`
  with `permission`/`resource`; e.g. `spawn`/`run`/`exit`, `fs/promises` paths) [docs]. Declaration travels in
  `capabilities.json` (build/package), the `.nshpkg` header (signed), dev builds, and compiled into Rust roots [docs].
  **IDE consequence:** the first-party scode app should either omit `capabilities` (trusted) or declare deliberate
  `fs`/`process` grants; runtime-loaded TSX extensions inherit the host's limits+grants and must be designed against
  the limits table above.

### 1.6 Performance model and known numbers (Q7)

Method notes first: numbers below are NSH's own published baselines [docs: comparison.md, performance.md];
devices/loads differ per row and the comparison page itself warns some GPUI figures are "not a like-for-like
comparison under one load". Treat as budgets to re-measure in spike S4, not guarantees.

- **Architecture:** app code (QuickJS or Rust) runs on an **engine thread**; one turn = one commit = one `MountBatch` in
  **one hop** to the main thread. Components run once; only bindings that read a changed signal re-run (text, one
  style prop, `<If>` branch, list rows). Unchanged styles/frames are not sent; a text-colour change does not
  re-measure text [docs: architecture, performance].
- **Per-node overhead (measured, former JS runtime caveat on table 2):** 200 buttons, first frame: Rust component 1.32
  ms JS / 0.77 ms core (1015 ops) vs TSX button 2.32 ms / 0.70 ms (**2415 ops**); updating all 200 titles: Rust
  0.42/0.42 ms (200 ops) vs TSX 0.77/0.36 ms (600 ops) [docs: performance.md]. Translation for scode: keep hot trees
  (gutter rows, status bar, file tree) as Rust components or flat TSX bindings; avoid `.map()` rebuilds —
  `<Each>`/virtual `List` (append 1 of 4 items: 4 mount items vs 22 for `.map()`) [docs: performance.md].
- **Known numbers [docs]:** engine start ~75-155 us; counter first frame (Mac Catalyst) ~1.05-1.15 ms; one tap JS+commit
  ~0.12 ms; TSX counter process-start-to-window (macOS) 146-165 ms vs AppKit window 132-139 ms; Rust app memory macOS
  ~22 MB vs ~19 MB AppKit label; sorting 100,000 rows in a Rust module called from TSX ~3 ms; 500-row quote table at
  1,000 updates/s (Linux): NSH Rust 18% of one core (GPUI Fast 20%), but at 20,000/s GPUI Fast 25% vs **NSH 73-78%**;
  stocks demo (22 sparklines, Linux) 117-120 FPS at 25-29% CPU; Linux packages seen 9.7-11.7 MB archives [docs:
  comparison.md numbers table].
- **Canvas frame model:** `draw` records ops in-app, travels as **one operation**; each redraw re-records everything
  (keep work proportional to what is shown; split static vs animated into stacked canvases; per-frame data belongs in
  animated values, which redraw natively with no app code per frame) [docs: docs/canvas.md "Performance"].
- **Editor at scale:** `nsh-base/src/editor/bench.rs` contains ignored benches `bench_highlight_200k`,
  `bench_wrap_200k`, `bench_diff_wrap_200k` over 200,000 lines ("only the rows in view are made, highlighting follows
  each edit line by line") [verified: bench.rs; docs: elements/editor.md]. **No timings were read** — running them is
  spike S4 exit criteria, not a claim here.

## 2. Recommended editor surface architecture

### 2.1 Options (Q2 a-f): capabilities, effort, risk

**(f) Built-in `nsh/base` `Editor` — RECOMMENDED PRIMARY.** Controlled (`value` +
`onChange({value})`, whole text) or uncontrolled (`defaultValue` + ref `value()`).
>50 built-in languages by name/alias/extension/file name; `register_language` /
`register_highlighter` in Rust for custom grammars (tree-sitter/TextMate scopes via
`EditorToken::from_scope`, off UI thread, time-budgeted) [docs]. Multi-caret, folding
(indent-based or `foldRanges`), soft wrap with Unicode line-breaking, find/replace (`search`,
`onSearchChange`, `replace/replaceAll` with `$1`/`${name}`), diagnostics (UTF-16 LSP positions pass
through; `tags`, `codeDescription`, `relatedInformation`), decorations (range/line styles, fonts measured, gutter +
overview-ruler marks, `blocks` with `renderBlock` for inline content between lines), line-number press (breakpoints),
completion list + inline completion (300 ms default delay) + definition links + code-action and hover events for LSP,
`onScroll`, parts styling (`classes`/`styles` per part). Input/IME goes through a native text input at the primary
caret [verified: mod.rs]. Weaknesses: whole-text `onChange`; no documented composition event; a11y = label +
text-input focus only; per-platform behaviour unverified here. Effort: **low**. Risk: medium (spikes).

**(a) Virtualised TSX `Text` rows (`List` + `Text`).** Each row is a native paragraph with spans;
`List` recycles cells and only creates near-viewport rows [docs: lists]. Shaping is the platform's
best (same engine as `Text`). But there is no caret/IME/editing/selection model across rows: one
`Text` selection stays inside one text block [docs: text.md] (a `View selectable`/`TextView`
selection spans texts, still read-only semantics); multi-caret, undo coalescing, bracket closing, composition
rendering, hit-testing by grapheme, and per-keystroke span rebuilds would all be ours. Variable row heights fight
`estimatedItemSize`. Accessibility per row = hundreds of text views. Effort: **high**.
Risk: high. Right tool for read-only surfaces — which NSH already provides as
`TextView` (Markdown/HTML/code blocks, selectable) and `DiffView` (side-by-side/unified,
word highlights, collapsible unchanged, line selection, annotations) [docs: llms index]. Use (a) only via those
components, not as the editable surface.

**(b) Skia canvas with `ParagraphBuilder`/`FontMgr` — NOT AVAILABLE as briefed.** No such API was found in docs or in
the 0.9.0 crate sources (S0 discrepancy 2); the brief's
`~/nsh/skia` checkout is absent on this machine. NSH's public canvas is (c). Building (b)
means an upstream nshm wrapping Skia (ParagraphBuilder hit-testing, FontMgr fallback matching the platform text
engines in S1.1) with no evidenced starting point. Effort: **very high**. Risk: very high. Revisit only if (f) fails
S1/S4 and upstream adds it (R1).

**(c) Canvas element (HTML Canvas2D subset).** `draw(cx, {width, height})` records 2D ops (paths, gradients,
`fillText`/`strokeText`/`measureText` -> width only, images, dashes, shadows, composites); platform replays natively
at screen resolution; redraws whole drawing when a read signal changes; animated-value arguments redraw per frame
natively [docs]. As an editor surface it inherits (a)'s missing model **plus** weaker text: no paragraph layout,
grapheme hit-testing, bidi or line-break API documented; GPUI canvas text is approximated (upright under rotation,
shrunk-not-narrowed for `maxWidth`, single-colour gradients, `strokeText` fills) [docs: gpui differences].
Accessibility: a canvas is one view; screen readers get its label only. Effort as editor: **high**; as
minimap/overview/ decoration rendering: **low** (and largely redundant — Editor has overview-ruler marks).

**(d) GPUI backend specifics.** GPUI is a **backend**, not a separate editor surface: one GPUI element paints the
whole view tree (quads, paths, glyphs, images); text is shaped on the engine thread with GPUI's text system and broken
into lines by NSH; input reuses the Windows backend's hit-testing/responder/scrolling/text-editing logic; AccessKit
for a11y. Differences that bite an IDE [docs: docs/gpui.md "Differences"]: transforms keep text upright (canvases
follow rotation/skew, text does not); opacity is per-colour not grouped; rounded clips cut text/borders/video/native
views by rectangle; **no `filter: blur`,
`backdropFilter`, `mixBlendMode`**; canvas text approximated as in (c); video is a
placeholder+`onError` on macOS/Windows (plays on Linux); web views sit above NSH drawing and need X11 on Linux.
Connecting fact: `nsh-base`'s Editor is a port of GPUI Kit's Editor, so GPUI is plausibly its home turf [verified:
mod.rs] — but `gpui` component is not installed here, so this is a spike item (S1), not a conclusion.

**(e) Custom native view hooks.** `nativeComponent<P,E>(name, spec)` in TSX /
`native(name)` in Rust: host app (or the app's own crate via `#[native_components(...)]`
on macOS/Windows/Linux/iOS/Android) registers a factory; NSH wraps it in a container view that clips, scrolls and
hit-tests like a `View`; props are `serde_json::Value`s resent on change, events come back as `NativeEvent`, commands
go out via ref [docs: native-components]. Web: page registers with `player.registerComponent`; unregistered name =
empty view + console warning. Power: embed a real platform editor (NSTextView subclass, GTK source widget...) inside
an NSH window. Costs: per-OS registration code (Swift/Kotlin/Rust x5), IME/a11y are whatever the embedded view gives,
layout/zoom/scroll sync is manual, packaging splits (standalone `nsh package` apps register from the app's crate;
embedded apps from the host). Effort: **high**. Risk: high. Keep as documented escape hatch (S5), not the plan of
record.

**WebGPU note (brief's (c) naming):** there is no TSX "WebGPU canvas". TSX gets `Shader`: one WGSL
`fn shade(uv: vec2f) -> vec4f`, `struct Uniforms` <= 4096 B, source <= 64 KiB, frame <= 4096
px/side, `shadersAvailable()` reactive (false in TUI / without `shader` feature) [docs: elements/shader.md]. A Rust
`GpuRenderer` runtime exists engine-side (`nsh-engine/src/gpu.rs`,
`GpuViews`, feature `shader` on wgpu) [verified] but no TSX element exposing it was found in the
Elements index. A wgpu text renderer would be a Rust nshm component owning shaping/IME/a11y itself: effort **very
high**, only as last resort.

### 2.2 Architecture

- **Primary: (f) `Editor` from `nsh/base` in TSX**, one per editor tab, inside a `DockArea` shell (dockable splits/tab
  groups/docks, layout is app-owned data, tab drag/drop + resize + zoom + lock owned by the area [docs:
  elements/dock.md]) with `ResizablePanelGroup` splits where docks are overkill. `Terminal` component for the
  integrated terminal (app supplies bytes via ref `write` + `onData`/`onResize`; the component starts nothing) [docs:
  elements/terminal.md].
- **Fallbacks, in order:** (1) same `Editor` built in Rust (`nsh_base::editor()`) if a TSX binding gap appears —
  identical component, different authoring surface; (2) (a) via `TextView`/`DiffView` for read-only previews only; (3)
  spike (e) `nativeComponent` for a single platform surface; (4) (c)/(b) custom canvas text only with a new upstream
  API (R1).
- **Rust `ext/` nshm (`scode-native`)** owns what TSX must not: LSP client processes, workspace index/search
  (ripgrep-style), git, file watching, custom `register_language`/`register_highlighter` setup, and any
  `#[native_components]` escape hatch. TSX owns windows, panes, Editor instances, find bar (app-drawn, per Editor docs
  example), completion/hover/code-action popups (`Overlay` anchored at `pageBounds` from
  `caretBounds()`/`rangeBounds(range)`), menus and keymap.
- **Buffer ownership decision is the spike:** controlled `value`+`onChange` (whole string per keystroke) vs uncontrolled
  `defaultValue` + pull via `await ref.value()` on save/ LSP sync, pushing foreign edits with `ref.edit(edits)` /
  `setValue`. Start uncontrolled for large files; measure both (S4).

### 2.3 Spike plan with exit criteria (each spike is a test, not an opinion)

| # | Spike | Method | Exit criterion (pass = proceed) |
|---|---|---|---|
| S1 | Editor × platforms | Run one mixed app on linux (installed), then `nsh component add gpui web tui` and run `--target gpui/web/tui`; type, multi-caret, fold, wrap, find on each | Checklist passes on Linux/macOS/Windows; GPUI/web/TUI divergences listed with severity; no platform where IME commit/caret placement fails |
| S2 | IME deep-dive | Pinyin/kana/dead-key composition in `Editor` vs `Input` on macOS/Windows/Linux; cancel/Escape paths | Composed text renders in-row with decorations intact (documented Editor behaviour holds); if app needs composition events, R3 upstream ask filed with repro |
| S3 | LSP wiring | TS client: diagnostics pass-through, `onCompletionRequest->presentCompletions`, inline completion, definition (`f12`/Mod-hover/Mod-click), code actions via `edit()`, hover via `Overlay` | Round-trip on a fixture repo; stale answers dropped (documented id behaviour); UTF-16 <-> offset conversions unit-tested (`offsetToPosition`/`positionToOffset`) |
| S4 | Scale/perf | 200k-line fixture; run `nsh-base` benches if a checkout is available; in-app: `nsh test --trace` + `--fps`, count `app.workCounts()` ops/textMeasures per keystroke for controlled vs uncontrolled | Typing stays within commit budget decided in PRD (suggested: p95 frame <= 16.6 ms on Linux dev machine); buffer-ownership decision recorded with numbers |
| S5 | Shell surfaces | `DockArea` save/restore (`Methods`/`Saving and restoring` in dock doc), `Terminal` PTY bridge from Rust ext, `MenuBar`/`Menu.setApplicationMenu`, `Command` palette from Elements index | Layout survives restart; terminal resize bytes correct; app menu shortcuts fire through `keymap` |
| S6 | A11y/keyboard-only | Full edit session keyboard-only on each desktop; screen-reader smoke (label, focus order, completion list `listbox` semantics per Elements index) | No mouse-required step in core flows; gaps logged against R4 |
| S7 | Headless/CI | `nsh test` suites (S2.4) incl. `--target tui` Cell snapshots and `--target linux` under `xvfb-run -a` | CI-green on a display-less Linux runner; screenshot diffs only on real-platform jobs |
| S8 | Extension sandbox | Load a tsx-only `.nshpkg` extension through the documented registry-stub pattern under lowered `--limits` + declared `capabilities` | Extension cannot exceed grants (refusals carry `ERR_ACCESS_DENIED`); rollback to previous build works |

### 2.4 Testing surface (Q5) — what exists [verified: `nsh test --help`; docs: testing]

- **Headless (default):** real runtime, no platform; "an approximate text engine" [docs: docs/web.md]. Each test file
  gets its own engine; `open(entry, options)` builds once per entry, 390x844pt viewport default; options: `platform`
  (`ios|android|macos| windows|linux|web`), `storage`, `network` routes or `"live"`, `clipboard`, `clock` (manual),
  `host {params, handlers}`, `modules` fakes (headless only), `locale`, `colorScheme`, `safeArea`, `width/height`.
  Capabilities declared in `nsh.json` are enforced headless too. Images do not load headless (no `onLoad`;
  `failImages` to force `onError`); sounds go to a fake speaker; picks/dialogs answered by the test or cancelled.
- **Steps** [docs: testing "Steps"]: selectors `id:`/`label:`/`text:`/`role:`/`view:`, `>>` descendant, `nth=`; `press`,
  `longPress`, `type` (per-key `onKeyPress`+`onChange`; headless caret at end unless the view keeps its own selection
  — `Editor` does), `clear`, `submit`, `scroll`, `hover`, `rightClick`, `paste`, `keyboard.press/down/up` (`"mod+k"`
  style), `drag`/`dragAndHold`/`drop`, `touch(pointers)`, `dropFiles(selector, uris)`, `wait/waitFor/waitUntil`,
  queries `texts()`, `value()`, `layout()`, `spanStyle()`, `viewStyle()`, `accessibility()`, `workCounts()`,
  `clipboard()`, `storage()`, `requests()`. Expected-failure codes:
  `ERR_NSH_TEST_NOT_FOUND/DISABLED/COVERED/UNSUPPORTED`, `ETIMEDOUT`.
- **Real platform:** `nsh test --target macos|linux|windows|gpui|tui|web|ios|android`. Same tests, platform's own input.
  `app.screenshot(path?)` / `app.window(id).screenshot()` return PNG `Uint8Array` — **real platform only**. Linux
  headless-display: `xvfb-run -a` [docs]. TUI: in-memory terminal, CI-suitable; `app.screenshot("cells.json")` returns
  UTF-8 JSON `{format:"nsh-tui-cells", version:1, width, height, rows[y][x]: {symbol, fg, bg, underline, modifiers}}`
  for exact Cell snapshot assertions [docs]. Web: headless Chrome/Edge/Chromium (`--browser <path>`). iOS: simulator;
  Android: device/emulator.
- **CI:** headless needs no display/device: `nsh test --junit results.xml` (JUnit XML), `--coverage` ->
  `.nsh/coverage/lcov.info` (headless only), `--filter`, `--jobs N` (host `cargo test` for `nsh.json "rust"` crates
  runs first) [verified: `nsh test --help`; docs: testing "In CI" with a GitHub Actions example]. Perf guard: assert
  on `--trace` op/item counts and `workCounts()`, not wall timings [docs].
- **Native tools:** `testID` prop maps to iOS `accessibilityIdentifier` / Android view-id resource name for
  XCUITest/Espresso/Appium/Maestro [docs]. Rust tests: `cargo test` (+ `nsh_testing` headless apps) [docs: rust.md
  "Testing"].

## 3. TSX/nshm module layout for the IDE UI (Q1, Q6)

### 3.1 App composition (how the pieces bind) [docs: rust.md, nshm.md, project-structure]

- **Mixed template (verified scratch):** TSX entry `App.tsx` + Rust in `ext/<name>-native/` listed in `nsh.json`
  `"dependencies": { "<name>-native": { "path": "ext/<name>-native" } }`. Swift/Kotlin/native-app embedding is out of
  scope for the IDE itself (standalone app).
- **Rust -> TSX surface:** one `#[native_module("scode-native")] fn native(registry)` calls
  `registry.register::<Comp>()` (component), `registry.module::<Mod>()` (stateless functions),
  `registry.class::<Cls>()` (stateful objects), `registry.assets(assets!())`, and `registry.setup(|| {
  register_language(...); register_highlighter(...); })` for per-engine setup. The attribute also generates `pub fn
  registry()` for Rust hosts/tests.
- **Signatures decide call semantics:** sync fn/member = runs inside the TSX call, returns value (`editor`-style getters
  are props); `async fn` = Promise task with NSH services; module fn with `cx: &mut ModuleCx` = platform op ordered
  with UI changes, returns Promise; `Signal<T>`/`Memo<T>` returned from `cx`/`async` = TSX `Accessor<T>` (one JS turn
  later); `AnimatedRef`/`AnimatedValue` bypass JS turns for high-frequency numerics; callbacks: `Callback<A,R>` (sync)
  or `post`/`call_async`; listeners named `on(...)` return `Stop` (TSX sees `() => void` unsubscribe); class instances
  freed on GC, `dispose()`, or `using` [docs: rust.md "Extending a Rust app with TSX"]. Types crossing: numbers,
  strings, `Option`, `Vec`, `#[derive(JsObject)]`, `#[derive(PropEnum)]`, class instances, callbacks.
- **Type generation:** every build command (`init build test dev run package publish check`) writes `.nsh/types` +
  `.nsh/tsconfig.json`; generated `.d.ts` per crate at `.nsh/types/<crate>.d.ts` from Rust types **including doc
  comments** (props/events/members; notes for Rust callers go under a `# Rust` heading in the doc comment to stay out
  of TS) [docs]. App `tsconfig.json` just extends `./.nsh/tsconfig.json` [verified: scratch]. `.nsh/` is
  gitignored/regenerated; never edit [verified: scratch `.gitignore`]. `nsh check` = TS 7 native compiler (downloaded
  once, no Node) after `cargo check` of crates [verified: `nsh check --help`]. **Our verification gap:** own-crate
  `.d.ts` generation did not complete here (S0, disk-full) — first PRD spike must confirm on a machine with space.
- **Hot reload boundaries:** TSX edits = HMR patches (<1 ms apply, ~120 ms save-to-screen; only edited top-level
  components re-render, top-level `signal()`/`createNavStack()` state survives, entry stays mounted) [docs:
  dev-server]. Full reload when: new `nsh` import, `capabilities` change, stale base build, unpatchable patch. Rust
  edits = rebuild + restart (state resets; desktop/GPUI hosts show "Update ready · Reload" first) [docs]. Dev builds
  skip release hardening (`eval` available); `nsh test` hardens [docs: sandbox]. Extensions: a loaded `.nshpkg` is a
  whole-module replace/add (S1.5), hot-reload boundary is the host app's load/rollback flow, not HMR.
- **Published nshm:** `nsh add <crate|github:o/r[@ver]|url|--path dir> [--features a,b]` writes `nsh.json
  "dependencies"` + pins `nsh.lock` (commit both), installs once per machine in `~/.nsh/nshms` (`NSH_HOME` overrides),
  builds shared in `~/.nsh/builds` (30-day GC); `nsh update [names]`, `nsh remove <names>` [verified:
  add/remove/update help + docs]. Features gate Cargo features (`nsh add nsh-extra --features camera`); `"targets"`
  limits Rust linking per `platform.os` (needs a `resolve.alias` stand-in for static imports on excluded targets;
  `import()` rejects there instead) [docs: nshm]. TSX-only nshm = Git repo with `nsh.json {name, version, nsh,
  exports{specifier: entry}, dependencies}`, versioned by tags; a Rust nshm may also export TSX via the same `exports`
  [docs]. Review warning from docs: an nshm's build scripts/macros run at build time and its code runs with the app's
  permissions; any crate can add manifest/entitlement/linker entries via `[package.metadata.nsh]` — review `nsh.lock`
  diffs like code.
- **Leave-outs:** `nsh package` builds the release runner with only reached parts when building locally (prints why each
  part is kept/dropped); name needed parts in `nsh.json "features": ["shader"]`. TSX importing a dropped part fails at
  load (`Could not find export 'Editor' in module 'nsh/base'`); Rust `nsh-base` defaults keep
  `editor/rich-editor/plot/term/highlight` [docs: project-structure]. Dev hosts always full.

### 3.2 Proposed files and exports (scode)

```text
scode/
  nsh.json                  name/id/version/build, dependencies{scode-native: path}, theme,
                            window defaults, features[], updater{github...} (capabilities only
                            if deliberately declared — see S1.5), singleInstance: true [assumed fit]
  nsh.lock                   committed (nsh add/remove/update maintain it)
  tsconfig.json              { "extends": "./.nsh/tsconfig.json", "include": ["**/*.ts","**/*.tsx"] }
  App.tsx                    mount(<Window id="main">...<Workbench/>)  (entry; nsh.json "entry" default)
  src/
    workbench/Workbench.tsx  DockArea shell: activity bar, editor group, sidebar, bottom panel
    workbench/keymap.ts      keymap.bind / keymap.load tables; editor.run(...) dispatch
    editor/EditorTab.tsx     <Editor> wrapper: value/defaultValue decision, diagnostics,
                             decorations, blocks, find bar, completion/hover popups (Overlay)
    editor/findBar.tsx       app-owned find/replace UI (pattern per Editor docs example)
    lsp/client.ts            TS side of LSP: completion/hover/definition/codeAction requests
    terminal/TerminalPane.tsx  nsh/base Terminal + byte bridge to ext PTY class
    git/Panel.tsx, search/Panel.tsx, settings/...
    pro/registry.ts          extension points (signal registries) — stub replaced by .nshpkg
    pro/index.tsx            registerExtensions() {}  (public stub; private pkg replaces file)
  ext/scode-native/
    Cargo.toml               nsh-core = "0.9.0", nsh-base = { version="0.9.0", default-features=false,
                             features=["editor","term"] }  [pattern verified in scratch Cargo.toml
                             with default-features=false on nsh-base]
    src/lib.rs               #[native_module("scode-native")] -> register/module/class/setup/assets
    src/lsp.rs               #[class] LspSession (async methods, Signal<Status> via cx/async)
    src/workspace.rs         #[module] Workspace: index/search/watch (async + blocking())
    src/git.rs               #[module] Git
    src/pty.rs               #[class] Pty (Terminal byte source)
    src/languages.rs         register_language / register_highlighter in registry.setup(...)
  assets/ (fonts/icons via TSX imports or crate assets!())
  .nsh/                      generated: types/, tsconfig.json, out/, rust-describe/ — gitignored
```

Scratch-verified starting point (deleted after inspection): `ext/scratch-native/Cargo.toml` had
`nsh-core = "0.9.0"` and `nsh-base = { version = "0.9.0", default-features = false }`; its `lib.rs`
exported `Badge` (component), `Format` (module), `Counter` (class) exactly as S3.1 describes, and
`App.tsx` imported `{ Badge, Counter, Format } from "scratch-native"`.

### 3.3 Window/title bar/desktop specifics [verified: scratch README; docs]

Default keeps the system title bar. Custom chrome: `<Window titleBar={{style:"hidden"}}>` +
`TitleBar` row from `nsh/base` (moves window, clears system controls only at the edge). Menus:
`MenuBar`/`Menu.setApplicationMenu` (`nsh/desktop` + capability `application`).
`nsh.json "window"` sets first-window launch options; `"application".quitMode`:
`platform|lastWindowClosed|explicit`; `"singleInstance": true` (Windows/Linux second launch
hands args+cwd to running app) — the natural fit for an IDE opening files from Finder/CLI [docs: project-structure].
`fileTypes` declares openable types -> `Application.on("openFiles")`.

### 3.4 Updates and extension delivery for scode (Q6 applied)

Ship app builds with `nsh package` per OS; self-update via `nsh.json "updater"` +
`nsh update-manifest` (+ signed patches). Ship TSX feature extensions (themes, language
packs without custom highlighters, panels) as `.nshpkg` via the S1.5 registry-stub pattern: host app (trusted,
first-party) loads a package whose declared capabilities are a subset of its own, under host-set limits; verify with
trusted roots + revocations; rollback = previous build number refused by monotonic check... (rollback in NSH = publish
flow keeps building higher `build`; host refuses older — the anchored guarantee is "build must grow", so design
extension rollback as "load previous build's package", not downgrade same number) [docs].

## 4. Risks, unknowns, gaps — each with its resolving test (Q8)

| # | Risk / unknown / gap | Evidence | Resolving test |
|---|---|---|---|
| R1 | No Skia ParagraphBuilder/FontMgr or TSX WebGPU text surface exists today; brief assumed `~/nsh/skia`/`webgpu` checkouts | S0 verified searches; Shader is per-pixel WGSL; Rust `GpuRenderer` engine-side only | None needed unless Editor fails: then file upstream ask "publish nsh-skia/nsh-gpu TSX element" with S4 numbers as justification |
| R2 | Controlled `Editor` sends whole text per keystroke (`onChange {value}`); cost at 200k lines unknown | docs editor; bench.rs exists, timings unread | S4: compare controlled vs uncontrolled+`edit()`; `workCounts()` + `--trace` ops per keystroke; run 200k benches from a checkout |
| R3 | No documented `Editor` composition event or `commitComposition()` (Input has both) | Editor props/events tables read in full; IME section silent on events | S2 with pinyin/kana/dead keys; smallest upstream change: add `onCompositionChange` + `commitComposition()` to EditorRef mirroring Input |
| R4 | Editor a11y = `accessibilityLabel` + text-input focus only; GPUI AccessKit drops custom actions/context-menu action | docs editor "Accessibility"; docs gpui "Differences" | S6 screen-reader pass; upstream: caret/selection announcements + AccessKit custom-action forwarding |
| R5 | `Input.insertText` no-op on GPUI; `captureKeys="text"` Linux/macOS only | docs forms/keyboard | S1 GPUI run; avoid depending on either in GPUI path; upstream: implement both (already scoped in docs) |
| R6 | `onFileDrop` "Linux and macOS for now" (desktops/headless); web/Windows drop behaviour unstated | docs testing steps table | S1 drop test per target; fallback: `Picker.pickFiles` (capability `picker`) |
| R7 | GPUI backend rendering deltas (no blur/blend, per-colour opacity, rectangular text clips, approximated canvas text, video placeholder) may leak into IDE chrome | docs gpui differences | S1 visual pass on GPUI target; keep IDE chrome within the supported subset (flat colours, no backdrop blur) |
| R8 | Own-crate `.d.ts` generation unverified end-to-end here (disk-full during `nsh check`); `~/.nsh/builds` sharing unmeasured | S0 verified failure | Re-run S0 on disk with free space: `nsh init --template mixed`, `nsh check`, confirm `.nsh/types/<crate>.d.ts` + doc comments; record first-build time |
| R9 | LSP/process/fs from TSX is capability-gated (`process` spawn/run/exit, `fs` roots refuse with `ERR_ACCESS_DENIED`); permissions model for opening arbitrary user files undecided | docs sandbox refusals table | S8: design decision test — first-party app omits `capabilities` (trusted) with Rust ext owning processes; extension pkgs get `host` bridge only; verify refusals in headless test |
| R10 | Headless text engine is approximate; screenshots need a real platform; `gpui/web/tui/android` components not installed on this machine | docs web/testing; verified component list | S7: CI = headless + `--target tui` Cells + `xvfb-run -a --target linux`; screenshot jobs only where a display/device exists; `nsh component add` in CI setup |
| R11 | No signature-help/inlay-hint/semantic-token Editor APIs found; custom highlighters are Rust-only (`registry.setup`) | Editor doc: decorations/token + `register_highlighter` (Rust) cover part | S3: prototype semantic tokens via decorations; smallest upstream change: TSX `registerHighlighter` binding + optional `onSignatureHelp` event |
| R12 | Multi-window/second-instance file-open handoff and DockArea restore across platforms untested | docs project-structure singleInstance/fileTypes; dock doc's Saving and restoring/Methods sections | S5: launch via `fileTypes` assoc + second-instance args on Win/Linux; DockArea save/restore round-trip per platform |
| R13 | Perf ceiling honesty: at sustained 20k updates/s NSH measured 73-78% core vs GPUI Fast 25% (500-row table) | docs comparison | S4 budget test on editor-scale workloads (diagnostic storms, completion filtering in TSX vs Rust); mitigation is Rust-side filtering, documented anyway |

## 5. API appendix — exact signatures/snippets read from docs or source

Snippets are quoted from the sources in S0. TSX types verified against generated
`.nsh/types` where marked; everything else [docs].

### 5.1 Editor (TSX) [docs: elements/editor.md; verified: base.d.ts]

```tsx
import { Editor, type EditorRef } from "nsh/base";
<Editor value={source()} onChange={({ value }) => source.set(value)}
        language="rust" class="flex-1" />               // controlled (whole text)
<Editor defaultValue={initial} ref={editor} language="rs" />   // uncontrolled
```

Key props (defaults): `value`, `defaultValue`, `language` (name|alias|ext|filename),
`placeholder`, `readOnly=false`, `autoFocus=false`, `lineNumbers=true`, `softWrap=false`,
`tabSize`, `hardTabs`, `folding=true`, `foldRanges`, `highlighting=true`, `autoClose=true`,
`autoIndent=true`, `activeLine=true`, `indentGuides=true`, `scrollBeyondLastLine=true`,
`scrollbarInset`, `fontFamily` (theme `font-mono`), `fontSize=13`, `lineHeight=20`,
`search {query, caseSensitive?, wholeWord?, regex?, inSelection?}`, `diagnostics[]`,
`decorations[]`, `blocks[]` + `renderBlock(block)`, `completion=false`,
`completionTriggerCharacters[]`, `inlineCompletionDelay=300`, `classes`, `styles`,
`minRows`, `maxRows`, `cursorSurroundingLines=1`, `showWhitespaces`, `rulers[]`.

Key events: `onChange({value})`, `onSelectionChange({selections})`, `onScroll({offset, contentSize, size})`,
`onSearchChange({result:{count,current,error}})`,
`onCompletionRequest({id, offset, position, query, queryStart, trigger, character?})`,
`onCompletionAccept({item})`, `onInlineCompletionRequest({id, offset, position})`,
`onDefinitionRequest({id, position, offset, range, trigger:"hover"|"press"|"key"})`,
`onCodeActionRequest({range, position, bounds?})`, `onHover({position, offset, range,
pagePosition, pageBounds, modifiers, diagnostics})`, `onHoverEnd()`, `onTextPress(...)`,
`onContextMenu({position, x, y, selection?})`, `onLineNumberPress({line})`, `onFoldChange`,
`onFindWithSelection({query})`, `onFocus/onBlur`.

`EditorRef` [verified: base.d.ts lines 4078-4160]: `focus()`, `blur()`,
`value(): Promise<string>`, `setValue(v)`, `edit(edits: EditorEdit[])`, `insert(text)`,
`selections(): Promise<EditorSelection[]>`, `setSelections(s)`, `run(command: EditorCommand)`,
`replace(text)`, `replaceAll(text): Promise<{count}>`, `fold/unfold/foldRecursive/
unfoldRecursive/foldLevel/foldRange(line|range)`, `folds(): Promise<...>`, `setFolds(f)`,
`scrollToLine(line)`, `canUndo()/canRedo(): Promise<boolean>`, `caretBounds():
Promise<EditorBounds|null>`, `rangeBounds(range): Promise<EditorBounds[]>`,
`scrollOffset(): Promise<Point>`, `setScrollOffset(p)`, `visibleRange()`, `selectedText()`,
`offsetToPosition(offset)`, `positionToOffset(position)`, `revealPosition(pos, center)`,
`goToLine(line)`, `showCompletions()`, `presentCompletions(id, items, incomplete?)`,
`hideCompletions()`, `presentInlineCompletion(id, text)`, `hideInlineCompletion()`,
`presentDefinitionLink(id, range)`, `hideDefinitionLink()`.
Positions are `{line, column}` with **UTF-16 columns from 0** (LSP-native); offsets are UTF-16 code units of
`value()`. `EditorCommand` is a string union of ~80 commands
(move/select/delete/indent/comment/fold/find/clipboard/completion/definition/code-action...).

Rust mirror: `nsh_base::editor()` with setters `.value(..) .language(..) .on_change(..)`; custom
languages/highlighters [docs: elements/editor.md]:

```rust
use nsh_base::editor::{register_highlighter, register_language, EditorLanguage};
#[native_module("my-app/native")]
fn native(registry: &mut Registry) {
    registry.setup(|| { register_language(&NIMBLE); register_highlighter("nimble", || Box::new(H::default())); });
}
```

### 5.2 Mixed-app wiring [verified: scratch files, since deleted]

```ts
// App.tsx (scratch)
import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Badge, Counter, Format } from "scratch-native";
const counter = new Counter();
mount(() => <Window id="main">{App}</Window>);
```

```rust
// ext/scratch-native/src/lib.rs (scratch) + Cargo.toml deps: nsh-core "0.9.0",
// nsh-base { version = "0.9.0", default-features = false }
#[native_module("scratch-native")]
fn native(registry: &mut Registry) {
    registry.register::<Badge>().module::<Format>().class::<Counter>();
}
#[derive(Debug, Clone, PartialEq, Props)]
pub struct BadgeProps { pub label: Prop<SharedString> }
#[derive(Debug, Clone, PartialEq, Event)]
pub enum BadgeEvent { Press }
#[component]
pub fn Badge(props: BadgeProps, cx: Scope<BadgeEvent>) -> impl IntoElement { /* ... */ }
```

`nsh.json` (scratch): `{"name":"scratch","id":"com.example.scratch","version":"1.0.0",
"build":1,"dependencies":{"scratch-native":{"path":"ext/scratch-native"}}}`. Root `tsconfig.json`:
`{"extends":"./.nsh/tsconfig.json","include":["**/*.ts","**/*.tsx"]}`; generated
`.nsh/tsconfig.json` sets `target ES2023, lib [ES2023, ESNext.Disposable], moduleResolution Bundler,
jsxImportSource "nsh", strict, paths nsh->./types/nsh/index.d.ts...`.

### 5.3 keymap, keys, clipboard, native components [verified .d.ts / docs]

```ts
export declare const keymap: Keymap;   // bind overloads, load(table), onAction, label(k)
keymap.bind("mod+k", openSearch);
keymap.bind({ "f9": () => editor.run("sortLinesAscending") });
keymap.bind("mod+shift+r", "editor::Rename", { context: "Editor" });
const off = keymap.bind("mod+k", h, { when: "notEditing", repeat: false, passThrough: false });
// onKeyDown KeyEvent: { key, code, modifiers, repeat, defaultPrevented, timestamp, cancelled }
// captureKeys={"none"|"all"|"text"|["mod+k"]}  (Rust: capture_keys(KeyCapture::...))
```

```ts
// Clipboard (nsh): writeText(text): Promise<"written"|"failed"|"requested">, write(item), readImage()
// nativeComponent (nsh) [docs: native-components.md]:
function nativeComponent<P extends object = {}, E extends object = {}>(
  name: string, spec: NativeComponentSpec<P, E>): (props: NativeComponentProps<P, E>) => JSX.Element;
```

### 5.4 Canvas, List/Scroll, Shader [docs]

```tsx
<Canvas style={{height:160}} draw={(cx, {width, height}) => { cx.fillStyle="#3b82f6"; cx.fillRect(4,4,40,40); }} />
// draw(cx, size) reruns on resize + when a read signal changes; ops travel as ONE operation.
// Rust mirror: canvas(Painter::new().fill_color(..).fill_rect(..)) / canvas(closure)
<List each={items} estimatedItemSize={52} ref={list} />      // list.scrollToIndex({index, viewPosition:0.5})
<Scroll contentOffset={{x:0,y:0}} maximumZoomScale={4} ref={sc}> // sc.scrollTo({y:0}); sc.zoomTo({scale:3})
<Shader source={WGSL} uniforms={{tint:"#38bdf8"}} />          // WGSL: fn shade(uv: vec2f) -> vec4f
shadersAvailable(); // reactive; false in TUI / shader feature off
```

### 5.5 Test driver [verified: scratch App.test.tsx; docs: testing]

```tsx
import { expect, open, test } from "nsh/test";
test("counts presses", async () => {
  const app = await open("./App.tsx");
  expect(app.texts()).toContain("Not pressed yet");
  await app.press("Press me");
  expect(app.texts()).toContain("Pressed twice");
});
```

```sh
nsh test                                   # headless; cargo test of "rust" crates first
nsh test --target tui --junit results.xml  # in-memory terminal, Cell-JSON snapshots
xvfb-run -a nsh test --target linux        # real GTK without a display
nsh test --trace --fps                     # mount batches + perf monitor readings
nsh run --limits memory=128MB,call=500ms   # rehearse embedded sandbox limits
nsh component add gpui web tui             # install missing runtimes (none present here)
nsh keygen keys/root && nsh keygen keys/release
nsh certify --root keys/root.secret --key keys/release.pub --apps 'com.example.*' -o keys/release.cert
nsh publish App.tsx --key keys/release.secret --cert keys/release.cert
nsh package App.tsx --target linux --format flatpak
```

### 5.6 Verbatim anchors for claims

- Editor model: "draws its text itself, as texts of display rows... typed text and input methods through a native text
  input kept at the primary caret" — `nsh-base-0.9.0/src/editor/mod.rs` [verified].
- Editor scale: "only the rows in view are made, and highlighting follows each edit line by line... Typing goes through
  the platform's input, so input methods (pinyin, kana, dead keys) and soft keyboards work" — elements/editor.md
  [docs].
- List scale: "A list of a million items costs about as much as a list of thirty" — docs/lists.md [docs].
- Sandbox call budget: 2 s per call default, heap 256 MB, nodes 200,000 — docs/sandbox [docs]; CLI rehearsal flag
  verified in `nsh run --help`.
- nshpkg never-Rust table and registry-stub extension pattern — docs/nshpkg.md [docs].
- Scratch failure: `No space left on device (os error 28)` archiving `libnsh_base-*.rlib` during `nsh check` in
  `/tmp/scratch`; scratch deleted per brief [verified, this session].
