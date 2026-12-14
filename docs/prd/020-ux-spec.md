# 020 — UX specification

| | |
|---|---|
| Status | Draft |
| Depends on | [010-product-scope.md](010-product-scope.md) |
| Owns | Information architecture, flows, keymap, palette, focus, feedback, feel |
| Last updated | 2026-12-14 |

## 1. Design principles

1. **The buffer is the interface.** Chrome earns its pixels; the editor is the default focus and
   regains focus after every command that does not explicitly need it.
2. **No waiting without feedback; no feedback for things under 100 ms.** Optimistic paint first,
   truth second.
3. **Keyboard is a first-class API.** Every command is addressable, discoverable in the palette,
   bindable, and shows its binding.
4. **One surface at a time.** No stacked modals. Panels replace, popovers float, toasts never block.
5. **Calm defaults.** No animations over 120 ms, no bouncing, no sounds, no badges except errors.
6. **State is visible.** Dirty, untrusted, LSP-broken, external-change: all have persistent,
   non-intrusive indicators.
7. **Undo is sacred.** No operation silently mutates buffers; remote/LSP edits are transactions and
   undoable as one step.

## 2. Information architecture

```text
┌──────────────────────────────────────────────────────────────────────┐
│  traffic lights / title: workspace — file — scode                  │  title bar 32px
├──────────┬───────────────────────────────────────────────────────────┤
│ EXPLORER │  tab strip: ● editor.rs ×   main.ts ×   +                 │  36px
│ ▾ src    ├───────────────────────────────────────────────────────────┤
│   main.ts│  1  fn main() {                                          │
│   lib.rs │  2      println!("hi");                                  │  editor
│ ▸ tests  │  3  }                                                     │
│          │                                                           │
├──────────┴───────────────────────────────────────────────────────────┤
│ Ln 2, Col 5   UTF-8   LF   Rust   ✓0 ⚠0   LSP: rust-analyzer        │  status 24px
└──────────────────────────────────────────────────────────────────────┘
```

- **Left rail:** explorer (default), search, extensions, settings — icon rail 44 px when panels are
  collapsed; expanded panel 240–360 px, resizable, remembered per workspace.
- **Editor area:** tabs + optional breadcrumb strip (P1).
- **Bottom panel:** problems/output/search results (P0: problems; P1: output). Collapsible, 30% max height.
- **Status bar:** always one line; items are buttons, not decoration.
- **Command palette:** centered overlay, 560 px wide, max 12 rows visible; appears in ≤ 100 ms.
- **No welcome tab after the first run**; welcome surface is a panel on empty workspace.

## 3. First run

1. Window opens with welcome: Open Folder (primary), Open File, Recent list, "Keyboard shortcuts" link.
2. No account, no tour, no telemetry prompt, no update check before first paint.
3. First folder open shows a one-time hint strip: "⌘P to jump to a file · ⌘⇧P for commands" with a
   dismiss X; never shown again.
4. If no LSP recipe matches an opened language: a single status-bar item "No language server" that
   opens a small sheet with "Install recipe" and "Ignore for this language".

## 4. Core flows

### 4.1 Open folder
Trigger: welcome button, File menu, CLI arg, drag-drop on window/dock.
- 0–100 ms: window chrome + empty editor surface painted.
- Explorer root entries stream in (dirs first, then files, case-insensitive).
- If a remembered file was open, restore it with cursor/scroll.
- Large folders (> 50k files): show "Scanning…" only in explorer header, cancellable; never blocks typing.

### 4.2 Quick open (⌘P)
- Input filters a prebuilt file index (updated by watcher).
- Rows: relative path with fuzzy-highlighted characters; right-aligned directory.
- Enter opens; ⌘Enter opens to the side (P1); Esc restores previous focus.
- Typing never re-scans disk on the UI thread; index updates are debounced.

### 4.3 Command palette (⌘⇧P)
- Lists commands with category, keybinding, enabled/disabled reason.
- Fuzzy match on title + category + id.
- Commands that need arguments prompt inline (e.g. "Go to Line…").
- Recent commands first on empty query; max 30 recents, stored per user.

### 4.4 Find in file (⌘F)
- Find bar overlays top-right of editor; input focused, current match selected.
- Toggles: Aa (case), ab (word), .* (regex), replace chevron.
- Enter/⇧Enter next/prev; Esc closes and returns focus to editor at last match.
- Match count "3 of 127"; zero state red but non-blocking.
- Matches beyond viewport are computed lazily; find never blocks typing > 16 ms.

### 4.5 Workspace search (⌘⇧F)
- Panel replaces explorer; query input with toggles and glob fields.
- Results stream grouped by file with match count; file rows expand.
- Click result opens at position; Esc clears focus but keeps results.
- Cancel button while running; results never exceed 10k rows (truncate + notice).

### 4.6 LSP feedback
- Diagnostics: squiggle color by severity, gutter dot, status counts. Hover shows message + source.
- Completion: list anchored at caret; first item selected; typing filters locally; server results
  merge without moving the caret; Esc dismisses; Enter accepts only when list is open and has a selection.
- Rename: inline field prefilled; Enter applies; preview count in field; errors as a toast with reason.
- Server states in status bar: starting (spinner ≤ 1 s), ready, error (click → details sheet with logs path and restart).

### 4.7 External change
- Clean buffer: reload silently, preserve cursor by anchor; status flash "Reloaded from disk" (1.5 s).
- Dirty buffer: non-modal banner above editor: "Changed on disk" [Reload] [Keep mine] [Compare (P1)].
- File deleted: banner "Deleted on disk" [Save as…] [Close]; buffer remains dirty.

### 4.8 Untrusted workspace
- On open, if untrusted: banner "Restricted mode"; extensions and LSP disabled, tasks disabled.
- "Trust" button opens a sheet listing what will run; trust is per canonical path; persists.
- Opening a parent/child of a trusted path re-evaluates (longest prefix wins).

## 5. Keymap (defaults)

| Action | macOS | Linux/Windows |
|---|---|---|
| Command palette | ⌘⇧P | Ctrl+Shift+P |
| Quick open file | ⌘P | Ctrl+P |
| Save / Save all | ⌘S / ⌥⌘S | Ctrl+S / Ctrl+Alt+S |
| Find / Replace | ⌘F / ⌥⌘F | Ctrl+F / Ctrl+H |
| Workspace search | ⌘⇧F | Ctrl+Shift+F |
| Go to line | ⌘G | Ctrl+G |
| Go to definition | F12 | F12 |
| References | ⇧F12 | Shift+F12 |
| Hover | ⌘K ⌘I | Ctrl+K Ctrl+I |
| Rename | F2 | F2 |
| Format document | ⇧⌥F | Shift+Alt+F |
| Next/prev diagnostic | F8 / ⇧F8 | F8 / Shift+F8 |
| Toggle comment | ⌘/ | Ctrl+/ |
| Multi-cursor add | ⌥click | Alt+click |
| Next occurrence | ⌘D | Ctrl+D |
| Select all occurrences | ⌘⇧L | Ctrl+Shift+L |
| Undo / Redo | ⌘Z / ⇧⌘Z | Ctrl+Z / Ctrl+Y |
| Close tab | ⌘W | Ctrl+W |
| Reopen closed tab | ⇧⌘T | Ctrl+Shift+T |
| Next/prev tab (MRU) | ⌃Tab / ⌃⇧Tab | Ctrl+Tab / Ctrl+Shift+Tab |
| Toggle explorer | ⌘B | Ctrl+B |
| Toggle panel | ⌘J | Ctrl+J |
| Zoom in/out/reset | ⌘+ / ⌘- / ⌘0 | Ctrl++ / Ctrl+- / Ctrl+0 |

Rules: single-chord only in v1 except the hover chord (⌘/Ctrl+K then ⌘/Ctrl+I); user overrides win;
conflicts are reported in the keybindings UI with both commands; OS-reserved combos are not bound.

## 6. Focus model

- Exactly one focus owner: editor, palette, panel, or overlay.
- Esc closes the top overlay; if none, returns focus to editor without changing selection.
- Clicking a panel keeps editor selection and scroll; clicking editor restores caret.
- Tab order: titlebar controls → rail → panel → tabs → editor → status bar. No focus traps.
- After command execution, focus returns to editor unless the command declares `keepsFocus: false`.
- Screen readers: focus changes announce region name; editor announces line/column on cursor move
  (debounced 300 ms) and selection size.

## 7. Feedback and timing

| Duration | Pattern |
|---|---|
| < 100 ms | No indicator. Paint optimistically. |
| 100 ms – 1 s | Inline subtle state: status bar text, caret-adjacent spinner, progress in list header. |
| 1 s – 10 s | Determinate progress where possible; cancel button. |
| > 10 s | Background job + toast on completion; never a blocking modal. |
| Errors | Toast for transient, banner for persistent, sheet for actionable detail. Never an alert dialog. |

Animation budget: 120 ms ease-out for panels, 80 ms fade for overlays, no spring, respects
`prefers-reduced-motion` equivalent (system accessibility setting).

## 8. Visual system

- **Typography:** UI 13 px system sans (SF/Segoe/Inter fallback); editor 13 px monospace
  (JetBrains Mono bundled, system monospace fallback). Line height 1.5 editor, 1.35 UI.
- **Density:** 4 px spacing grid; 28 px list rows; 24 px status bar; 32 px title bar.
- **Color:** token-based (background, surface, border, text, muted, accent, danger, warning, success,
  plus 12 syntax tokens). Two built-in themes: "Paper" light, "Graphite" dark; system-follow default.
- **Contrast:** WCAG AA for UI text, AAA for editor text where possible; high-contrast theme P1.
- **Icons:** 16 px monochrome, 1.5 px stroke; no colored icon set.
- **No blue-on-blue accents:** accent used only for focus rings, active tab underline, progress.

## 9. Settings UX

- Settings UI: searchable list of common settings with typed controls (boolean, enum, number, string,
  font picker, keybinding capture). Every row shows the JSON key and a link to edit JSON.
- JSON editor uses schema completion and inline validation; errors never block saving other keys;
  invalid values fall back to default with a status-bar warning.
- Precedence visible: "Default / User / Workspace" chips; reset per key.
- Changes apply live; settings needing restart are marked and offer "Restart now".

## 10. Error and empty states

- **Empty editor:** subtle logo/wordmark, "⌘P Open file", recents.
- **Empty folder:** "This folder is empty" + New File button.
- **Empty search:** "No results" with the effective globs shown and a "Clear filters" action.
- **Empty problems:** check mark + "No problems".
- **Crash:** window-level recovery sheet on next launch: "scode closed unexpectedly" with
  restore/discard, log path, and a copyable report (local only).
- **Corrupt settings:** load defaults, back up the bad file, banner with path.
- **No LSP:** status item, not a modal; editor stays fully usable.

## 11. Menus

- macOS: standard app menu, File/Edit/Selection/View/Go/Run(P1)/Window/Help. Every item maps to a
  command id. No custom titlebar controls on macOS beyond traffic lights + centered title.
- Linux/Windows: in-window menu bar (32 px) with the same structure; Alt opens, arrows navigate.
- Right-click editor menu: Cut/Copy/Paste, Go to Definition, Peek (P1), Rename, Format, Command Palette.
- Explorer context: New File/Folder, Rename, Delete, Copy Path, Reveal, Open in Terminal (P2).

## 12. Performance-feel rules (testable)

1. Any key press paints within one frame at 60 Hz, or the UI shows a busy caret (never both silent and late).
2. Opening a 10 MB file shows first screen before syntax finishes; highlighting fills in progressively.
3. Scrolling never waits for syntax, search or LSP; missing tokens paint as plain text.
4. Panels animate only transform/opacity; no layout thrash.
5. Typing during workspace search is unaffected (search runs on separate threads, results batched at 30 Hz).
6. No spinner for operations that finish < 100 ms; spinners appear only after 150 ms to avoid flicker.
7. Idle: no visible or hidden repaint loops; cursor blink is the only animation.

## 13. Usability test script (M1 gate)

Five developers, 30 minutes, no help:
1. Open a repo, find `src/main.rs` via quick open, go to line 100.
2. Type a function, undo, redo, save.
3. Find all `unwrap()`, jump between matches.
4. Trigger completion and accept an item; rename a symbol.
5. Split? (P1) — skip; instead toggle explorer and panel.
Success: all five complete without a question; median task time under the script's budget; one
"where is X" question max. Findings become issues, not doc edits.

## 14. Out of scope for this doc

Menus for P1 features, theming marketplace, mobile layouts, terminal UI, accessibility audit
procedures (see [120-testing-and-tla.md](120-testing-and-tla.md)).

## 15. Binding resolution (detail)

- Layers: user keybindings > workspace keybindings > defaults. Later layers override by command id,
  not by keystroke; removing a binding uses `"-command"`.
- Contexts are boolean expressions over `editorFocus`, `inputFocus`, `paletteOpen`, `panelFocus`,
  `readOnly`, `composing`, `trusted`, `language:<id>`. A binding runs only when its context is true.
- Editor focus: the Editor handles its own commands first; app bindings that must win use the
  `overFocused` option, which is allowed only for palette, save, find, and global navigation.
- Chords: a prefix keystroke starts a pending chord (1.5 s); Esc cancels; the status bar shows the
  pending prefix. Only hover uses a chord in v1.
- Conflicts: at load, two enabled bindings for the same context/keystroke are both listed in the
  keybindings UI with their commands; the later layer wins deterministically, never silently.
- Platform mapping: `mod` = Command on macOS/iOS, Control elsewhere; reserved OS combos are rejected
  at bind time with an error naming the combo.
- Tests: table-driven resolver tests for layers, contexts, chords, conflicts, and platform mapping.

## 16. Accessibility contract

- Regions: title bar, activity rail, sidebar, tab strip, editor, status bar, panel, overlay. Each has
  a stable accessible name and role.
- Editor: announce line/column and selection size on cursor move (debounced 300 ms); announce
  diagnostics count changes in a polite live region; completion list is a listbox with active item.
- Focus: opening/closing an overlay moves focus predictably and restores it on Esc; no focus traps;
  Tab order follows the visual order.
- Status: progress and errors are polite live regions, never assertive for typing-related events.
- Contrast: all UI text AA, editor text AAA where possible; high-contrast theme maps tokens to
  system colors; focus rings are never removed without a replacement.
- Keyboard-only: every P0 flow (open, find, edit, save, rename, search, settings) is completable
  without a mouse; tested each release.
- Gaps: the NSH Editor exposes a label and a text-input value that returns the whole document per
  read; there are no caret/selection announcements. Upstream ask in [040 §3](040-editor-substrate.md)
  G3. Until then, the shell announces context around the editor.

## 17. Internationalization

- All UI strings use stable IDs in `locales/en.json`; no concatenated sentences; placeholders are
  named (`{count}`, `{name}`), with plural forms via ICU MessageFormat.
- Locale resolution: explicit setting > OS locale > English. RTL layout is P2; logical properties
  only in new styles.
- Pseudo-locale build (`en-XA`) runs in CI to catch truncation and hardcoded strings.
- Dates/numbers via `Intl`; file paths and code are never translated.
- No runtime translation downloads in v1; community locales ship in releases after review.
