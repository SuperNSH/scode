# 040 — Editor substrate and integration

| | |
|---|---|
| Status | Draft v0.2 (rewritten after NSH research) |
| Depends on | [030](030-architecture.md), [ADR-0001](../adr/0001-editor-substrate.md), [ADR-0002](../adr/0002-editor-delta-contract.md) |
| Owns | Editor capabilities, gaps, integration contract, IME, large files, benchmark plan |
| Last updated | 2026-12-14 |

## 1. Decision in one paragraph

Use NSH's built-in `nsh/base` `Editor` as the text surface and buffer owner. It is a Rust component
(rope buffer via `ropey`, multi-caret, selections, undo, folding, soft wrap, find/replace,
diagnostics, decorations, native input/IME, LSP-facing events). scode registers languages and
highlighters, wires LSP, styles parts, and mirrors the text in `scode-doc` for diffing, search,
save and sync. We do **not** fork the Editor in v1, and we do **not** build a second text engine.

Evidence: `nsh-base-0.9.0/src/editor/` includes `buffer.rs`, `layout.rs`, `highlight.rs`,
`completion.rs`, `keymap.rs`, `bench.rs`; the component doc states it "draws its text itself, as
texts of display rows … typed text and input methods through a native text input kept at the primary
caret", and `bench.rs` ships ignored benches at 200,000 lines. Full source map in
[`research/nsh-integration.md`](../../research/nsh-integration.md).

## 2. What NSH provides (verified or documented)

| Area | Capability | Evidence |
|---|---|---|
| Buffer | Rope (ropey); UTF-16 positions/offsets at the TSX boundary; the Rust `EditorText`/highlighter API is byte-based | crate source, `base.d.ts` |
| Editing | Insert/delete, selections, multi-caret (Alt-click, mod+D, mod+shift+L), line move/duplicate/delete, indent/outdent, comments, auto-close, auto-indent | Editor docs + key table |
| Undo | Built-in undo/redo with coalescing, `canUndo`/`canRedo`, `EditorCommand` enum (no numeric ids) | `EditorRef` |
| Display | Line numbers, active line, indent guides, whitespace, rulers, folding (indent or `foldRanges`), soft wrap with Unicode line breaking, scroll beyond last line | props |
| Find | `search {query, caseSensitive, wholeWord, regex, inSelection}`, replace/replaceAll with `$1`/`${name}`, results count/current/error; matches capped at 10,000 (capped count is not distinguished) | props + ref |
| Input | Native platform text input at primary caret; IME composition rendered in-row; platform keymaps incl. Cocoa keys | docs + source |
| LSP surface | `onCompletionRequest/Accept`, `onInlineCompletionRequest`, `onDefinitionRequest` (+ hover-only underline via `presentDefinitionLink`), `onHover/onHoverEnd`, `onCodeActionRequest`, diagnostics props, decorations, `edit()`, `offsetToPosition`/`positionToOffset` | `base.d.ts`, `mod.rs` |
| Snippets | LSP snippet placeholders (defaults/empty only); Tab/Shift+Tab walk; Escape/edit ends the walk; insertion is one undo step, later placeholder typing coalesces like normal typing | `completion.rs`, `snippet.rs` |
| Styling | Per-part `classes`/`styles`, 8 theme token kinds, decorations (range/line), gutter and overview marks, block widgets with `renderBlock`; extra classes (variables/operators/punctuation) need decorations, not tokens | docs + source |
| Scale | Only visible row views are built; display/token/fold indexes are O(lines); ignored benches at 200k lines. NSH's own 2026-12-10 bench: `rows_height` after an edit on a 200k-line file ~20 ns (soft wrap), 60 visible rows + width ~0.37 µs | docs + `bench.rs`, `nsh/docs/dev/performance.md` |
| Read-only surfaces | `TextView` (Markdown/HTML/code), `DiffView` (side-by-side/unified, word highlights) | docs |

## 3. What NSH does not provide (gaps and our workaround)

| # | Gap | Impact | Our workaround | Upstream ask (smallest change) |
|---|---|---|---|---|
| G1 | No edit-delta event; `onChange` sends the whole value. In uncontrolled mode the Editor keeps up to 64 unechoed full copies (≈640 MB at 10 MB) | Incremental LSP sync needs text, not just ranges; boundary copies grow with file size | Upstream event **first**; until it lands use echoing controlled mode (default) or the U1(a) one-line stop-gap; uncontrolled only with a measured cap | Add `onChange({ value, edits })` where edits are `EditorEdit`-shaped **with inserted text** (existing `Change` carries range+len only), plus echo draining; U1(a) skips retention when no echo |
| G2 | Composition state is internal (`composition_rev`, composition part); no app-facing event or `commitComposition` on `EditorRef` | App cannot show custom composition UI or force commit on save/blur | Rely on native in-row composition; test IME aggressively; disable auto-save during composition | Expose the existing composition state as an event; add `commitComposition()` |
| G3 | Accessibility = label + a text-input value that is the **whole document** per read; no caret/selection announcements; rows are focusable(false) | Screen readers get an O(file) string, not a line context; large files are costly; no navigation | Keyboard-first design; shell announces region context; P1 audit | U3: return caret line ± context + `line:column` from the sink; add live-region selection announcements |
| G4 | No signature-help/inlay-hint/semantic-token events | Some LSP features cannot be fully surfaced | Decorations for semantic tokens (P2); signature help as an overlay via hover API (P1 design) | `onSignatureHelp`, `onInlayHints`, token API |
| G5 | Highlighting registration is Rust-only (`register_language`/`register_highlighter`) | Cannot add user grammars from TSX/extension | Ship language packs in Rust; extensions request packs, host registers | TSX binding or extension-host highlighter ABI |
| G6 | Controlled echo cost per keystroke | Whole-value prop/render cost | Echoing controlled is the safe default (drains copies); measure it in S4; upstream delta event (G1) removes the trade-off | Delta event (G1) |

These gaps are tracked as risks R2–R4, R11 in the research doc and are release gates where noted.

## 4. Ownership matrix

| Concern | Owner | Notes |
|---|---|---|
| Buffer, selections, undo, folding, wrap, find | NSH Editor | No duplicate state in scode |
| Rendering of text/caret/selection | NSH Editor | We style parts, not paint glyphs |
| Language registration, tokenization | NSH Editor + `scode-syntax` highlighter | `registry.setup` at app start |
| LSP processes/protocol | `scode-lsp` | Rust, tokio, stdio |
| Mapping Editor events → LSP requests | `ext/scode-native` wiring | TSX passes events to typed module |
| Diagnostics/decorations | `scode-lsp` produces, TSX passes to Editor | UTF-16 positions |
| Save/encoding/EOL/conflict | `scode-workspace` | Pulls value, atomic write |
| Shadow document/diff/revisions | `scode-doc` | Never painted, never authoritative |
| Large-file policy | `scode-native` + workspace | Mode switch, warnings |
| Accessibility behaviour | NSH + scode UI | Shared responsibility; tracked |

## 5. Integration contract

### 5.1 Value mode

- **Default until U1 lands: echoing controlled.** `<Editor value={text()} onChange={({value}) =>
  text.set(value)} />`; the echo drains the Editor's unechoed buffer. Uncontrolled is **not** the
  default: it retains up to 64 full copies (`controller.rs` `UNECHOED_LIMIT`), one per keystroke.
- **Uncontrolled** is allowed only after the U1(a) stop-gap is vendored/merged (skip retaining when
  the app does not echo) or for read-only/large-file mode with a measured cap.
- TSX ref methods that return values are **Promises**: `await ref.value()`, `selections()`,
  `scrollOffset()`, `canUndo()`, `caretBounds()`, `folds()`, `replaceAll()`. Save and reload flows
  must handle the await points and re-check revision after each.
- Programmatic edits use `ref.edit(edits)` (one undo step; it returns nothing). `scode-native`
  records the edits it passed before the call, so the next `onChange` reconciles against a known
  batch instead of double-counting. The Editor does not echo transaction ids.

### 5.2 Events we consume

| Editor event | Handler |
|---|---|
| `onChange({value})` | `scode-doc.observe(value)` → delta; dirty mark |
| `onSelectionChange({selections})` | status bar; LSP context on demand |
| `onCompletionRequest({id, offset, position, query, trigger})` | LSP completion; reply `presentCompletions(id, items)` |
| `onCompletionAccept({item})` | telemetry-free local metric; the Editor already applied `insertText`/`range`; apply only `additionalTextEdits` via `edit()` if present |
| `onDefinitionRequest({id, position, trigger})` | LSP definition; open/reveal app-side (await ref); `presentDefinitionLink` only for hover underline |
| `onHover({position, pageBounds, ...})` / `onHoverEnd` | LSP hover; render `Overlay` anchored at bounds |
| `onCodeActionRequest({range, position, bounds})` | LSP code actions; render menu; apply workspace edit |
| `onSearchChange` | app find bar state (Editor owns matching) |
| `onContextMenu`, `onLineNumberPress`, `onFoldChange`, `onScroll` | shell/status/panel integrations |

### 5.3 Request identity and staleness

- Completion, inline completion and definition requests carry an `id`; call the matching
  `present*`/`hide*`. Hover and code action have no id — the Editor drops stale answers itself.
- A new keystroke cancels the LSP request token; for completion/definition, also `hide*` the old id.
  Do not invent hide calls for hover/code-action races.
- Diagnostics carry document version from `scode-doc`; older versions are merged or dropped, and the
  app must re-push after a document version change (marks are not version-checked by the Editor).

### 5.4 Positions

- Editor uses `{line, column}` with **UTF-16 columns from 0** (LSP-native). `scode-doc` stores
  UTF-16 offsets and UTF-8 bytes; all conversions go through one module with property tests.
- TSX offsets are UTF-16 code units of `value()`. The Rust highlighter API (`EditorText`,
  `EditorTextEdit`) is **byte-based**; `scode-syntax` converts at that boundary, not once globally.

## 6. IME

Composition is delegated to the platform input at the caret. Requirements:
1. Composed text renders in-row (NSH behavior); no app-side preedit overlay needed for v1.
2. Auto-save, external reload and LSP `didChange` debounce are suspended while composition is active;
   without a composition event we detect it via a "recent input burst" heuristic and defer 300 ms.
3. Shortcuts never intercept composition (NSH platform behavior); verify per platform.
4. Tests: macOS US/German/Japanese (Romaji→Kana→Kanji), Linux IBus Pinyin, Windows TSF Pinyin;
   Escape cancels; Enter commits; focus loss commits or cancels per platform.

Exit criteria for M5: no character loss, no duplicate insert, no composition text committed twice,
caret stays at the composition start, undo removes the whole composed word (or the committed text
as one group).

## 7. Large files

| Size | Mode | Behavior |
|---|---|---|
| ≤ 20 MB | Normal | All features; highlighting time-budgeted |
| 20–100 MB | Large | Highlighting on visible rows only; LSP disabled by default; decorations from search only; warning once |
| > 100 MB | Read-only | Open for viewing/search/copy; editing requires explicit override; save disabled |

Rules:
- Never block the UI on open; read chunks on IO, hand the value to the Editor once, then paint.
- The mirror uses block hashing above 20 MB; diffs are block-local.
- Find is Editor-native; workspace search skips files > 5 MB by default (configurable).
- Tests: 10 MB, 50 MB, 100 MB fixtures; RSS and time-to-first-screen recorded.

## 8. Performance plan (spike S4)

Questions:
0. Verify the whole-text copy and the 64-unechoed-copy buffer at 1/10/50 MB uncontrolled; if it
   persists, uncontrolled mode is unsafe above 256 KB and the upstream delta patch becomes the M1
   release gate, not an optimization.
1. Cost of `onChange` whole-value at 10k / 100k / 200k lines: copy, JS boundary, diff, GC.
2. Controlled vs uncontrolled per keystroke: `workCounts()` ops, text measures, frame time.
3. Editor 200k-line benches from `nsh-base` on Linux x86_64 and macOS arm64 — **real-font
   variants** (the in-tree benches use a fake measure at `editor/bench.rs:83-84`), plus
   `bench_highlight_200k`/`bench_wrap_200k`.
4. Diagnostics storm: 5k diagnostics, 10 updates/s; frame time and decoration diff cost.
5. Multi-caret: 1k cursors, typing burst.

Methods: `nsh test --trace --fps`, `app.workCounts()`, injected typing via test driver, wall-clock
frame traces, and a Rust micro-harness around `scode-doc::diff`. Record p50/p95/p99 and ops.

Exit criteria:
- p95 keystroke→paint ≤ 16 ms at 10k lines, ≤ 25 ms at 100k lines (large mode) on reference
  hardware; else escalate to ADR-0002 alternatives (upstream delta, native component, fork).
- Diff ≤ 5 ms p95 at 10 MB; ≤ 15 ms at 100 MB block mode.
- No frame > 50 ms during a 10k-line scroll.

If S4 fails:
1. Push the upstream delta event first (days, not weeks).
2. If controlled-echo remains the bottleneck, apply U1(a) (no retention without echo) and use
   uncontrolled + pull, mirroring on idle 150 ms and on save, accepting coarser LSP sync.
3. If the Editor itself is the bottleneck, evaluate a fork (Apache-2.0 permits it) or a
   `nativeComponent` per platform; both reopen ADR-0001.

## 9. Undo, save and external reload

- Undo is the Editor's. Save does not clear it. **`setValue` is undoable by design**, so external
  reload must recreate the Editor instance (or use the U5 `replace_document` patch); `setValue`
  alone would let Ctrl+Z resurrect old content.
- Dirty state is tracked by `scode-doc` (mirror revision vs saved revision), not by the Editor.
- Save flow: suspend composition → `await value()` → compare hash with mirror → write atomically →
  re-check revision before marking saved. If the file changed on disk since load, go to conflict flow
  ([090-workspace-io.md](090-workspace-io.md)).
- LSP edits: `scode-native` records the batch it passes to `ref.edit()`, applies it, and reconciles the next `onChange` against that batch.
  Cross-file rename is sequenced per file; each file is one undoable Editor edit.

## 10. Acceptance criteria

1. Typing, selection, multi-caret, undo/redo, folding, wrap toggle and find/replace work on
   macOS, Linux and Windows (M5) without app-side text logic.
2. Every language pack registers and highlights without restart; unknown language opens as plain
   text and says so once.
3. Diagnostics, completion, definition, hover and code actions round-trip with correct UTF-16
   positions on a fixture repo.
4. IME matrix passes on macOS/Linux at M1; Windows (TSF) at M5.
5. Save/reload never loses text; conflict path never overwrites without consent.
6. 10k-line typing p95 ≤ 16 ms; 100k-line large mode remains usable; S4 numbers recorded.
7. A11y: keyboard-only core flows pass; screen-reader gaps documented with upstream issues.

## 11. TLA+ and tests

- `DocSync.tla` models Editor value → mirror → revision → LSP sync, including out-of-order results
  and resync-on-mismatch. Invariants: mirror length equals Editor length after drain; revisions
  monotonic; no delta lost.
- Rust property tests mirror the actions (`observe`, `apply_local`, `resync`, `ack`).
- UI tests (NSH test driver): type, select, multi-caret, fold, find, IME via platform test where
  available; golden screenshots only on real-platform jobs.
