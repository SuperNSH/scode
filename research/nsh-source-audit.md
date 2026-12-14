# NSH source audit v2 — built-in Editor and NSH integration vs PRD claims

| | |
|---|---|
| Status | Audit complete v2 (read-only; no code or docs changed) |
| Owner | worker (Track D) |
| Last updated | 2026-12-14 |
| Depends on | `docs/prd/040-editor-substrate.md`, `050-syntax-intel.md`, `060-lsp.md`, `080-ui-nsh.md`, `docs/README.md` |
| Output | `research/nsh-source-audit.md` (this file, the only file written) |

## 0. Method, sources, abbreviations

- PRD chapters read in full: `docs/prd/040-editor-substrate.md` (195 lines),
  `050-syntax-intel.md` (194), `060-lsp.md` (231), `080-ui-nsh.md` (185), `docs/README.md` (270).
- Rust source pinned: `NB` = `~/.cargo/registry/src/index.crates.io-*/nsh-base-0.9.0/`,
  `NC` = `…/nsh-core-0.9.0/`. All `file:line` below is relative to `NB/` unless prefixed `NC/`.
- Web docs fetched 2026-12-14 from `https://nsh.dev/llms.txt` links (append `.md`):
  `elements/editor.md` (59,555 bytes), `elements/dock.md`, `elements/text-view.md`,
  `elements/diff-view.md`, `docs/forms-and-keyboard.md`, `docs/accessibility.md`,
  `modules/nsh.md` (keymap section). Cited as `editor.md`, `dock.md`, etc. with section names.
- Every row: PRD claim (`path:line`) -> source (`file:line`) -> VERIFIED / PARTIAL / WRONG -> fix.
  "No source" = searched the named crate and found no such symbol; absence claims name the
  exhaustive list searched (e.g. the full `EditorEvent` enum).
- Numbers below are taken from source constants or are arithmetic on them (shown as such).
  No benchmark was run; no timing is claimed as measured.

## 1. Claim-by-claim table

| # | PRD claim (path:line) | Source evidence | Verdict | Fix |
|---|---|---|---|---|
| C1 | Editor files exist; doc quote "draws its text itself… native text input kept at the primary caret"; ignored 200k benches (`040:18-21`) | `src/editor/mod.rs:1-11` (near-verbatim); `src/editor/bench.rs:30` `LINES=200_000`, `:293-294` `#[ignore] bench_highlight_200k`; but module gated `#[cfg(all(test, feature="highlight"))]` `mod.rs:14-15` | VERIFIED (gate omitted) | Add "bench module needs feature `highlight`". Files `layout.rs` exists (`276` lines) as cited. |
| C2 | Rope via ropey; UTF-16 at API boundary (`040:28`, `040:103-106`) | `src/editor/buffer.rs:15,94` ropey `Rope`; positions UTF-16 `src/editor/data.rs:8-17`; offsets UTF-16 `mod.rs:689-700`. BUT Rust highlighter API is byte-based: `EditorText::rope/len/read_line` `src/editor/highlighter.rs:95-131`, `EditorTextEdit.start_byte/old_end_byte/new_end_byte` `:163-182`; internal `Buffer` offsets are bytes `buffer.rs:3` | PARTIAL | Scope the claim to the TSX/JS boundary. "No API exposes UTF-8 offsets" (`040:105`) is false for the Rust API app crates use. |
| C3 | Multi-caret Alt-click, `mod+D`, `mod+shift+L`; line move/duplicate/delete, indent, comments, auto-close/indent (`040:29`) | Alt-click pushes selection `src/editor/controller.rs:1185,1199-1200`; `mod+d`/`mod+shift+l` `src/editor/keymap.rs:76-77`; full table `keymap.rs:45-88,187-222`; command enum `mod.rs:340-535` | VERIFIED | — |
| C4 | Undo/redo with coalescing, `canUndo`/`canRedo`, "command ids" (`040:30`) | `can_undo/can_redo` `mod.rs:645-652`; coalescing `buffer.rs:597-634,677-696`; there are no ids: `run(command: EditorCommand)` enum `mod.rs:340,603-605` (JS string names per `editor.md` Commands) | PARTIAL | Delete "command ids"; name the enum. Returning ref methods are Promises in JS (C20). |
| C5 | Display: line numbers, active line, indent guides, whitespace, rulers, fold by indent or `foldRanges`, soft wrap Unicode, scroll beyond last (`040:31`) | Props `mod.rs:97` (line numbers), `:121`,`:124`,`:187`,`:191`,`:206` fold_ranges, `:101` soft_wrap, `:128` scroll_beyond; `src/editor/line_break.rs:15-49` | VERIFIED | — |
| C6 | Find: `search{query,caseSensitive,wholeWord,regex,inSelection}`; replace `$1`/`${name}`; results count/current (`040:32`) | Struct `data.rs:74-93`; result `data.rs:109-118` also has `error` (PRD omits) and count is capped: `MATCH_LIMIT=10_000` `src/editor/state.rs:33-34` | PARTIAL | Add `error` field and the 10,000-match cap to the PRD contract (see §2.5). |
| C7 | Native input at primary caret; IME in-row; platform keymaps incl. Cocoa (`040:33`) | Sink input at caret `src/editor/view.rs:1645-1731`; Cocoa keys `keymap.rs:115-131` (ctrl+a/e/b/f/p/n/h/d/k/t) | VERIFIED | — |
| C8 | LSP surface list incl. `presentDefinitionLink`, diagnostics/decorations props, `edit()`, offset converters (`040:34`) | Events `mod.rs:278-309`; props `mod.rs:154-159`; `edit` `mod.rs:581-583`; converters `:692-700`. Caveat: `presentDefinitionLink` only answers trigger `hover` (`mod.rs:802-808`) | PARTIAL | State the hover-only scope (C31). |
| C9 | Snippets: placeholders, Tab walk, Escape/edit ends, "one undo step" (`040:35`) | Subset only, variables resolve to default/empty, never environment (`src/editor/snippet.rs:5-10`); insert is one edit (`completion.rs:1224-1237`) but walk-typing afterwards is ordinary coalesced typing (`buffer.rs:357-362,606-613`), not snippet-scoped | PARTIAL | Say "insertion is one undo step; subsequent placeholder typing groups by word like any typing". |
| C10 | Per-part `classes`/`styles`; "token styles via language registration"; gutter/overview marks; `renderBlock` (`040:36`) | Parts `src/editor/parts.rs:58-154` (35 parts); marks `data.rs:277-369`; blocks `data.rs:411-481`. `EditorLanguage` has no token-style field: only `syntax_hint` or a highlighter factory (`src/editor/languages.rs:148-155,207-222`) | PARTIAL | Replace "token styles via registration" with "token colors via theme palette; registration supplies grammar/highlighter only". |
| C11 | "Only visible rows are built; highlighting follows edits line by line" (`040:37`) | Views: `RowWindow` margin/ahead `src/window.rs:11-25`, used `controller.rs:1845`. Data: display map rebuilt for all lines (`state.rs:403-405`), token slots `Vec<Option<Known>>` per line (`highlight.rs:195`), fold candidates per buffer (`state.rs:738-750`) | PARTIAL | Say "only visible row views are built; display/token/fold indexes are O(lines)". |
| C12 | `TextView` (Markdown/HTML/code), `DiffView` side-by-side/unified + word highlights (`040:38`) | `src/diff/mod.rs:247,537-541`; `text-view.md` (Markdown/HTML/code blocks); `diff-view.md` | VERIFIED | — |
| C13 | G1: whole-value `onChange`; `buffer.text()` per edit; up to 64 unechoed copies in uncontrolled mode; ≈640 MB at 10 MB (`040:44`) | Whole text `mod.rs:233-235`; `report_text` allocates `buffer.text()` `controller.rs:1612`; `UNECHOED_LIMIT=64` `controller.rs:32-34`; push/pop-front `:1621-1624`; retention only while `reported_pending` was already true `:1613-1626`. 64 x 10 MB = 640 MB is PRD arithmetic on the constant, correctly bounded, not measured | VERIFIED | Keep, but add the condition: copies accumulate only when the app never echoes `value` back (uncontrolled). Controlled echoing drains them (`controller.rs:460,469-475`). |
| C14 | Workaround/default: uncontrolled by default; controlled only <256 KB (`040:44,72-74`; `080:66-67`) | Same lines as C13: uncontrolled is exactly the mode that fills `unechoed` (`state.rs:366-374`); nothing in uncontrolled mode ever clears it | WRONG (self-contradictory) | Default must be echoing controlled mode (pass `onChange` value straight back) or the U1 patch first. The 256 KB rule protects the controlled path the PRD relegates. |
| C15 | Upstream ask: "Add `onChange({value, edits})` reusing the existing `Change` records" (`040:44`) | `Change` is `pub(crate) {range: Range<usize>, new_len: usize}` `buffer.rs:27-37` — byte ranges and lengths only, no inserted text. Inserted strings exist only in the private undo `Edit{offset,old,new}` `buffer.rs:72-79` | PARTIAL | Ask must extend `Change` with the new text (captured at `buffer.rs:366-374`) or emit `EditorEdit`-shaped records; as written the ask cannot drive LSP sync alone. |
| C16 | G2: composition internal (`composition_rev`, part); no event, no `commitComposition` (`040:45`; `README.md:168-169`) | `composition_rev` signal `controller.rs:113-116`; part `parts.rs:85-86`; exhaustive `EditorApi` `mod.rs:556-815` has neither. (The underlying `Input` element does have both — `docs/forms-and-keyboard.md` Input methods — but Editor does not re-expose them; sink wires `on_composition_change` internally `view.rs:1727`) | VERIFIED | — |
| C17 | G3: a11y = "label + text-input focus; no caret/selection announcements" (`040:46`) | Label prop `mod.rs:183-184`. Also: sink exposes `accessibility_value` = the whole document text, calling `content.text()` per read (`view.rs:1713-1722`); rows are `focusable(false)` (`view.rs:242,533,604`); replacing-decoration label boxes are accessible with source text (`view.rs:1486-1488`); no caret/line announcement code exists in `view.rs`/`controller.rs` | PARTIAL | Gap is real but description wrong/incomplete: screen readers get the entire document as the field value (costly on large files), not just a label. |
| C18 | G4: no signature-help/inlay-hint/semantic-token events (`040:47`; `060:28,31`) | Exhaustive `EditorEvent` `mod.rs:232-310` contains none. Semantic tokens are still possible via decoration `token` (`data.rs:271-276`); inlay via `blocks`/`label` (`mod.rs:165`, `data.rs:286-302`) | VERIFIED | Note the decoration/block workarounds in the PRD already; keep "no event". |
| C19 | G5: registration Rust-only; `registry.setup` (`040:48,59`; `050:20-22`) | `register_language(&'static EditorLanguage)` `languages.rs:188-194`; `register_highlighter(language:&str, make: impl Fn()->Box<dyn EditorHighlighter>+'static)` `:207-210`; both panic outside an engine `:185-187,204-206`; `editor.md` "Your own languages" shows `registry.setup(|| { register_language… })`; runtime-built language must be `Box::leak`ed `languages.rs:182-183` | VERIFIED | Add the `'static` leak consequence for runtime packs. |
| C20 | `ref.value()`, `scrollOffset()`, `selections()` used synchronously (`040:73,169`; `080:66,76`) | Rust signatures are sync (`mod.rs:569,668,592`) but JS: "Methods that return a value return a `Promise` … so `await` them" (`editor.md` Methods, with `await editor.value()` examples) | WRONG for TSX | Every PRD TSX sketch must `await` value/selections/scrollOffset/canUndo/replaceAll/caretBounds/folds/etc. Save/composition-suspend flows become async races (C28). |
| C21 | `edit(edits)`: ranges as-is, one undo step, returns nothing, no transaction ids (`040:76-78`) | `mod.rs:578-583`; overlapping edit silently dropped `:578-579`; processor clamps to bounds/floor and no-ops identical (`buffer.rs:342-356`); `\r` normalized (`buffer.rs:347-351,711-728`) | PARTIAL | Recorded-batch reconcile (`040:77,172`) must tolerate dropped/clamped/normalized edits — derive the truth from the next `onChange` diff, not the submitted batch. |
| C22 | Event table (`040:84-92`) | Missing entirely: `Focus`,`Blur` (`mod.rs:239-242`), `TextPress` (`:265-268`), `FindWithSelection` (`:269-273`). Payloads incomplete: completion needs `queryStart` (`completion.rs:230-232`); definition needs `offset`,`range` (`definition.rs:54-66`); code-action `bounds` is `Option` (`definition.rs:78-82`); hover carries `offset,range,pagePosition,modifiers,diagnostics` (`hooks.rs:45-64`); search payload is `{result}` (`mod.rs:243-246`) | PARTIAL | Replace table with §3.2 inventory verbatim. |
| C23 | "Every request uses the NSH `id`… call `present*`/`hide*` exactly once"; new keystroke -> app calls `hide*` (`040:96-98`; `080:72-73`) | Ids exist only on completion/inline/definition (`completion.rs:219-222,253-255`; `definition.rs:54-57`). Hover/code-action requests have no id (`hooks.rs:45-64`; `definition.rs:73-82`). Editor itself drops stale answers (`mod.rs:771-783,790-800,802-808`), hides definition link on edit/scroll (`definition.rs:149-157`), ends hover on edit/scroll (`mod.rs:262-264`) | PARTIAL/WRONG | Delete "exactly once" and the manual hide-on-keystroke rule; the editor is the staleness authority for these three. App-side LSP cancellation tokens are still needed (editor cannot cancel server requests). |
| C24 | Diagnostics carry `scode-doc` version; older merged/dropped by Editor (`040:99`; `060:110-114`) | `EditorDiagnostic` has no version/id field (`data.rs:137-166`, exhaustive). Prop effect resolves and wholesale-replaces (`controller.rs:397-406`; `state.rs:1342-1346`); marks are then carried through edits (`diagnostics.rs:79-95`) and shrink to empty when fully replaced (`:80-84`) | PARTIAL | Version filtering is purely app-side before setting the prop. Say so; the Editor will happily carry stale marks until replaced. |
| C25 | >50 built-in languages by name/alias/extension/filename; highlighting internal (`050:18-19`) | `LANGUAGES` has 57 entries incl. `PLAIN_TEXT`, i.e. 56 named (`language.rs:859-916`); lookup `language.rs:920-960`. Highlighting only when `Syntax::Builtin(hint)` makes a syntect highlighter; without feature `highlight` it warns and returns none (`highlight.rs:157-171`); empty hint = plain (`:124-128`) | VERIFIED (conditional) | Count is "56 + plain text". Note feature-gate/syntect-miss silently yields plain text for a named language. |
| C26 | Highlighter trait gets `EditorTextEdit` per change, "off the engine thread"; budget ≈25 ms native / 4 ms wasm; at least one line; `false` = call again (`050:80,91-98`) | Trait `highlighter.rs:35-79`; edit shape `:152-182`. Job runs off-thread (`highlight.rs:77-91`) with `SLICE` 25 ms / 4 ms (`:54-61`), checked between lines. But `edited()` is invoked synchronously on the engine thread when the parser is home (`highlight.rs:428-430`); only queued to `pending` while a job is out (`:430,541`). Budget return doc `highlighter.rs:43-54` | PARTIAL | `edited()` must be near-free (record the edit only); all parsing belongs in `highlight()`. A single huge line can overrun the slice (check is per-line, `highlight.rs:1085`). |
| C27 | Several edits at once reach highlighter as tree-sitter `InputEdit`s (`050:91-93`) | "Several changes made at once … come as one edit over the lines they touched" (`highlighter.rs:156-158`); new text = one whole-buffer edit (`highlight.rs:356-379`); places (`start/old_end/new_end` points) computed only for app highlighters (`highlight.rs:398-403`) | PARTIAL | Multi-caret typing arrives as one span, not per-caret edits; injection layers are the app highlighter's own problem (no layer API exists). |
| C28 | IME: suspend auto-save/reload/`didChange` during composition via burst heuristic; shortcuts never intercept (`040:112-114`) | No composition signal reaches the app (C16), so suspension is impossible except heuristically. Internally: sink holds text while composing (`controller.rs:879-887`), commit applies held text without completions (`:1059-1072`), completions hidden at start (`:1066-1069`). Editor keys are bound `When::Always, for_focus` (`controller.rs:539-560`); no source guarantee about desktop IM key interception (keymap doc only promises it for iOS/Android) | PARTIAL | Mark "suspend" and "never intercept" as unverified app-side obligations, not NSH behaviour. Known upstream hazard: Linux emptied-sink retype can double-insert (`controller.rs:896-903` comment). |
| C29 | Large-file modes ≤20 MB / 20-100 MB / >100 MB; "hand value once" (`040:125-133`) | No size modes/thresholds exist in props (`mod.rs:76-228`). Open path: whole `String` -> `Rope::from_str` (`buffer.rs:515-518`) -> `DisplayMap::rebuild` (`state.rs:403-405`). Lookahead/guess limit highlight work (`highlight.rs:63-75`), not memory | PARTIAL | These are scode policies to build, not NSH features. Budget the whole-string + rope + display-map cost at open; there is no streaming/chunked open API. |
| C30 | External reload via `setValue` "clears undo" (`040:166-167`) | `set_value` doc: "Replaces the text, as an edit undo takes back" (`mod.rs:573-575`); `Ed::set_text` -> `Buffer::set_text`, one undoable prefix/suffix edit (`controller.rs:1383-1397`; `buffer.rs:386-433`). The history-clearing `Buffer::reset` is `#[cfg(test)]` only (`buffer.rs:435-449`) | WRONG | Blunt §6.1: reload via `setValue` keeps undo; undo after reload replays edits against the old document. Fix = new Editor or U8. |
| C31 | Definition: "if single local range, `presentDefinitionLink(id, range)`; if cross-file, open" (`060:136-139`) | Of the three triggers (`definition.rs:39-48`), only `hover` is answered by underlining the *origin* symbol range (`mod.rs:802-808`; `editor.md` example `presentDefinitionLink(e.id, target.originRange ?? e.range)`); `press`/`key` require the app to navigate (`revealPosition` same-file or open file) | WRONG | Rewrite: hover -> underline origin; press/key -> app opens/reveals target. `presentDefinitionLink` never navigates. |
| C32 | Completion item mapping incl. `additionalTextEdits` as second transaction (`060:121-124`) | `EditorCompletionItem` fields are exactly label/kind/detail/documentation/insertText/filterText/sortText/range (`completion.rs:72-102`); no `additionalTextEdits`, `data`, `preselect`, `commitCharacters`. Kind enum has 25 variants with JS names (`:117-201`) | PARTIAL | The "second transaction" is not just P0-limited, it is lossy unless scode stores edits app-side keyed by item identity — `onCompletionAccept` fires *after* insertion with the presented item (`completion.rs:1241-1244`), so correlation is possible but racy with fast typing. |
| C33 | Accept replicates to other carets; snippets "expand in place" (`060:127-129`) | Plain items: replicate only to *empty* carets on the same line preceded by the same prefix (`completion.rs:1506-1538`). Snippets: single-range edit at primary caret only (`:1224-1226`), then placeholder walk (`:1249-1313`) | PARTIAL | Document the asymmetry; multi-caret snippet acceptance in other editors is not replicated (see §2.3). |
| C34 | Fold state "preserved by anchors" when passing/updating `foldRanges` (`050:109-111,189`) | Setting `foldRanges` clears candidates but keeps `folded` (`controller.rs:347-354`; `state.rs:761-766`). After an edit, app folds are carried (`state.rs:967-975`; `fold_set.rs:129-158`) but the *folded set* drops every fold touching the edited span (`fold_set.rs:97-122`; `state.rs:979`). Normalization silently drops empty/crossing/duplicate-start ranges (`fold_set.rs:37-59`) | PARTIAL | Answer to S1 question (`050:189`): prop updates don't reset folds, but edits inside a fold unfold it. LSP `FoldingRange` extra keys ignored (`data.rs:483-486`). |
| C35 | Supply grammar indent/bracket hints to Editor (`050:30,112-116`) | No per-line indent API. Only `EditorLanguage::indent_after(fn(&str,&str)->bool)` / `outdent(fn)` whole-line predicates (`languages.rs:157-172`). Bracket matching is native (`mod.rs:389-390` command; `parts.rs:91-93` part) but scanner/language-config based, not tree-sitter ancestry | WRONG (indent) / PARTIAL (brackets) | Tree-sitter indents need an upstream hook (U10) or scode-owned newline handling; brackets need no decorations. |
| C36 | Token classes keyword/type/function/variable/string/number/comment/operator/punctuation/constant/macro/tag/attribute/invalid (`050:99-101`) | `EditorToken` has 8 kinds only: comment/keyword/string/number/title/attr/built/deletion (`data.rs:371-392`). `from_scope` returns `None` for "variables, punctuation, operators" by design (`highlighter.rs:249-255,264-335`) | WRONG | Semantic-token fidelity ceiling is 8 colors; unmapped text is plain. Packs cannot add subclasses through tokens (decorations `class/style` can, per-range). |
| C37 | One Editor per tab; limit active + 2 MRU mounted (`080:55-57`) | `DockArea` places *every* panel of a group in its content frame, hiding non-displayed ones (`tab_group.rs:1-8,225-233`); rendered content is kept while placed (`dock_area.rs:29-33`) | PARTIAL | Straightforward `DockArea` keeps all tab Editors mounted. MRU cap requires `removePanel` (loses editor state) or `visible:false` panels — a deliberate trade-off to price (R6). |
| C38 | DockArea owns tabs/drag/resize/persistence (`080:15-16,55-58`) | Controlled `layout` or `defaultLayout`; whole-layout `onLayoutChange` on every edit incl. resize/selection (`dock_area.rs:258-264,380-386`); persistence helpers `to_state/from_state` (`dock/mod.rs:71-79`) | VERIFIED | Save must be debounced — event fires per resize tick (`dock.md` Saving). Zoom-to-fill also exists (`toggleZoom` `dock_area.rs:524-541`), unused by PRD. |
| C39 | Zoom drives `fontFamily/fontSize/lineHeight` signal (`080:78-79,99`) | No zoom prop. Font props trigger relayout effect (`controller.rs:355-374`); sizes also scaled by platform `fontScale` in `drawn_font` (`controller.rs:2091-2111`) — app zoom and system text size multiply | PARTIAL | Each zoom step is a full display rebuild; account for compounding with OS font scale (terminals ignore it, `font_scale=1`). |
| C40 | `registry.setup`, `presentCompletions`/`edit()` wiring in Rust ext (`README.md:155,165`) | As C19/C32. JS ref methods returning values are Promises (C20); void methods (`edit`, `run`, `present*`, `hide*`) are fire-and-forget | VERIFIED | — |
| C41 | Fork permitted, Apache-2.0 (`040:161-162`) | `Cargo.toml:26` `license = "Apache-2.0"` for nsh-base | VERIFIED | Workspace dependency licenses are a separate check (not audited). |
| C42 | `keymap.bind/load` tables in TSX (`080:22-23` file list) | TSX `keymap.bind(keystroke, handler, options?)` and `keymap.label` exist (`modules/nsh.md` keymap section); no `keymap.load` in that API. Rust `NC/src/keymap.rs:917,1058-1073` `Keymap::find/find_in` is the engine side. Editor's own focused bindings win over app bindings unless `overFocused:true` while focused (`editor.md` Keys; `controller.rs:524-583`) | PARTIAL | Drop `load` from the TSX design or source it from the actions system with a citation; audit every app shortcut against `keymap.rs` editor tables. |

## 2. Behaviour details the PRD lacks

### 2.1 Undo grouping — `buffer.rs`

- Caps: at most 1000 undo steps (`buffer.rs:22-23,631-633` drops oldest) and a merged step
  stops taking edits at 10,000 constituent edits (`:24-25,611`). No redo cap is stated in source.
- Merge rule (`record`, `:606-613`): next edit merges into last step only if the group is
  still "open", kind is `Typing` or `Deleting` (never `Other`), selections after the last
  step equal selections before this edit, and no word-break occurred. `Other` (commands,
  `edit()`/`setValue`/replace-all paths) is always its own step.
- Word-break: typing whitespace immediately after a word char starts a new step
  (`:357-362`) — hence "undo a word at a time" (`editor.md` Editing). Typing runs coalesce
  append/backspace/delete runs (`coalesce`, `:677-696`).
- Group breaks: any caret move (`controller.rs:603-611` `break_undo_group` on `Moved`),
  any press (`:1204`), undo/redo themselves (`buffer.rs:465,486` sets `open=false`).
  Consequence PRD misses: an LSP/format `edit()` landing right after typing can merge
  only if kind/selection rules allow — `edit()` uses `Other`, so it never merges; but a
  second `edit()` also never merges with the first. Rename/format = reliably one step.
- `set_text` (controlled `value`, `setValue`) diffs common prefix/suffix and records one
  `Other` step (`buffer.rs:386-433`) — so a formatter round-trip through controlled
  `value` is undoable to the pre-format text. PRD `040:166-167` gets this backwards (C30).

### 2.2 Text normalization and positions

- All inbound text normalizes `\r\n`/`\r` to `\n` (`buffer.rs:3-5,711-728`); offsets in
  `value()` therefore differ from on-disk CRLF byte offsets (`mod.rs:689-691`).
  `scode-doc`/LSP sync must send the normalized text as the document content.
- `offset_of` (UTF-16 position -> byte) clamps: past-end line -> text end, past-end
  column -> line end, mid-surrogate column -> char start (`buffer.rs:296-308`).
  Diagnostics resolve with the same clamping and reversed ranges are swapped
  (`diagnostics.rs:23-25,60-71`). Silent clamping hides off-by-one LSP bugs.

### 2.3 Multi-caret replication

- Typing/commands act at every selection (`type_text` `controller.rs:822-844`; sink edits
  replay as backspace/delete/insert commands per caret `:922-940`). Alt-click adds a caret
  (`:1185,1199-1200`); Alt+Shift drag (Ctrl+Alt on Linux too) makes block selections
  (`:1186-1192`); add-caret above/below commands `commands.rs:353-354`.
- Completion plain accept replicates by prefix heuristic (C33); snippet accept does not.
- Occurrence selection (`mod+d`/`mod+shift+L`, `commands.rs:786,815`) wraps by literal
  text of primary selection (word at caret if caret) — no regex. Caret count is unbounded
  in source; PRD's 1k-caret spike (`040:145`) measures a real unknown.
- Primary selection is last; `SelectionChange` reports all (`mod.rs:236-238`).

### 2.4 Folds

- Candidates: app `foldRanges` if given (normalized, C34), else indent-based
  (`fold.rs` via `state.rs:738-750`). `folding=false` clears candidates and folds
  (`controller.rs:311-326`).
- `onFoldChange` reports folded set (nested included, deduped vs last report,
  `controller.rs:1556-1570`-area `report_folds`) after folds, edits, and caret-into-fold
  unfold (`state.rs:901-916`). Folded rows move carets out to fold start line end
  (`state.rs:951-962`).

### 2.5 Find/replace semantics — `search.rs`, `state.rs`, `controller.rs`

- Engine: `regex-cursor` over rope chunks, linear-time; `^`/`$` multiline; Unicode
  case-folding for insensitive queries (`search.rs:1-17,236-248`). Plain query is escaped
  (with `\r\n`->`\n` normalization, `:227-233`).
- Cap: matches stop at 10,000 (`state.rs:33-34`); `count` reports the capped number with
  no truncation flag (`data.rs:109-118`; `state.rs:721-727`). **Replace-all operates only
  on the capped set** (`controller.rs:1499-1504`) — silent partial replacement beyond cap.
- Incremental: for line-local patterns (no match can contain `\n`, `search.rs:257-299`)
  only edited lines are re-searched after one change (`:301-333`); multi-line patterns
  rescan the whole text on change. Empty matches are allowed but never two at one offset
  (`:86-89,426-440`); dedup at match end.
- `whole_word` is boundary-based, punctuation-query friendly (`search.rs:482-499`):
  a word char is `[A-Za-z0-9_]` Unicode-alphanumeric + `underscore` (`:496-499`), *not*
  language `word_chars`.
- `inSelection`: scope snapshot taken when it turns on (carets' lines if no selection),
  carried through edits (`state.rs:634-637,701-707`; `search.rs:176-195`).
- Replace current semantics are subtle: if primary selection is not on a match,
  `replace()` first jumps to next match and returns without replacing
  (`controller.rs:1454-1457`); after a replace it advances from replacement end so a
  replacement containing the query is not re-matched (`:1468-1486`).
- Replacement expansion `$1`/`${name}` applies only with `regex:true`; plain replacement
  is literal; `$$` is a literal `$` via the regex `interpolate` (`search.rs:109-125,452-480`).

### 2.6 Diagnostics/decorations diffing and limits

- No diffing, ids, or caps in the Editor: the props effect resolves the entire new array
  and replaces state on every change (`controller.rs:397-418`; `state.rs:1342-1400`).
  Passing an equal-but-new array re-resolves (sort, `diagnostics.rs:60-77`) and bumps
  marks/text revisions (visible rows relayout). PRD `080:71` "diff before passing" is
  therefore load-bearing, not optional.
- After resolution, marks ride through edits for free (`diagnostics.rs:79-117`, biases:
  typed-at-start/end stays outside, typed-inside grows, fully-replaced shrinks to empty).
  Row lookup is optimized for many short marks: short = <=256 bytes (`app_highlight.rs:16-22`),
  long marks scanned separately (`:75-103`).
- Tokens: innermost decoration token wins; `class`/`style` layer over it
  (`app_highlight.rs:105-120`). Labels: single-line non-empty ranges only, earlier label
  wins overlaps, hidden while focus+caret/selection touches range (`data.rs:286-302`).
  Fonts: innermost decoration font wins per property; rows grow with largest size
  (`data.rs:259-264`; `state.rs:468-500` font runs).
- Gutter strip appears only while a gutter mark exists; overview ruler marks >=6pt,
  lanes left/center/right/full (`data.rs:305-369`).

### 2.7 Scroll, reveal, zoom

- `onScroll` fires once laid out and only when (offset,contentSize,size) changed
  (`controller.rs:1599-1601`; event doc `mod.rs:300-309`). Wrap makes content width =
  viewport width and x-offset meaningless (`mod.rs:305-307`).
- Reveals before first layout are queued, last wins; `setScrollOffset` drops a pending
  reveal (`controller.rs:1680`-area `reveal_offset`; `editor.md` Methods).
  Out-of-range line ref calls (`fold`, `goToLine`, lines in `foldRange` checks) are
  no-ops with a log warning (`mod.rs:542-553`), not errors.
- `cursorSurroundingLines` default 1, capped at quarter viewport height (`mod.rs:199-202`);
  `scrollBeyondLastLine` default screenful (`:125-128`).
- Zoom: see C39. Text also grows with `fontScale` automatically (`controller.rs:2091-2111`).

### 2.8 IME / sink mechanics — `controller.rs`, `view.rs`, `state.rs`

- A 1pt invisible native input sits at the primary caret (`view.rs:1682-1731`), multiline,
  autocorrect off, paste reported. Sink empties at 256 bytes when not composing
  (`controller.rs:28-30,941-944`) — long IME/dictation bursts are chunked through commands.
- While composing, sink changes are held, not inserted (`:879-887`); on commit, held text
  is applied with completions suppressed (`:1059-1072`). Composition renders in-row at the
  primary caret, shifting following spans (`state.rs:249-280,1058-1170`-area spans).
- `empty_sink` refuses while composing (`controller.rs:1043-1053`); sink-caret following is
  ignored while composing or with multiple carets (`:956-987,1009-1013`).
- Backspace in an empty sink is forwarded as a command (soft keyboards) (`:1086-1096`).

### 2.9 Accessibility (beyond C17)

- Sink stays in the accessibility tree despite 0.02 opacity specifically so platforms do
  not remove it (`view.rs:1695-1703`). Its accessibility value is the full text, so a
  screen reader can read off-screen content — but every a11y read allocates `text()`
  (`view.rs:1715-1721`), the same O(file) cost as `onChange`.
- `DockArea` tab bars/panels and handles are properly roled (`tab_group.rs:6-8`;
  `dock.md` Accessibility) — editor content is the weak surface, chrome is fine.

### 2.10 Highlighting pipeline — `highlight.rs`, `app_highlight.rs`

- Tokens are kept per line on the engine thread; edits move them (kept/guessed tokens stay
  visible until re-highlighted, `highlight.rs:331-447`). Jobs run on a blocking thread
  (off-thread helper `:77-97`); wasm runs inline within a frame.
- Viewport-first passes then lookahead 1000 lines (`:73-75`); jumps >500 lines past the
  frontier use a fresh-state `guess()` with 40 lines context when the highlighter supports
  it (`:63-71,561-575`). A tree-sitter highlighter that does not implement `guess()`
  shows stale/kept tokens after a jump until the frontier catches up — PRD must implement
  `guess` or accept this.
- Built-in highlighter is syntect line-by-line with state checkpoints (`highlight.rs:16-22`);
  it is not tree-sitter. Any grammar-accurate behavior is scode's adapter's job.

## 3. API inventory (exact signatures)

Rust names below; JS/TSX names are camelCase per `editor.md` tables (props/events/methods).

### 3.1 `EditorProps` (`mod.rs:76-228`), 34 props

`value: Option<SharedString>`, `default_value: Option<SharedString>`, `language: Option<SharedString>`
(default plain), `placeholder`, `read_only=false`, `auto_focus=false`, `line_numbers=true`,
`soft_wrap=false`, `tab_size: Option<u32>` (language default), `hard_tabs: Option<bool>`,
`folding=true`, `auto_close=true`, `auto_indent=true`, `active_line=true`, `indent_guides=true`,
`scroll_beyond_last_line: EditorScrollBeyond` (default true=screenful), `scrollbar_inset: EdgeInsets`,
`font_family: Option<SharedString>`, `font_size: Points=13`, `line_height: Points=20`,
`search: Option<EditorSearch>`, `diagnostics: Vec<EditorDiagnostic>=[]`, `decorations: Vec<EditorDecoration>=[]`,
`blocks: Vec<EditorBlock>=[]`, `render_block: Option<Renderer<EditorBlock>>`,
`gutter_decorations_width: Points=3`, `classes: EditorClasses`, `styles: EditorStyles`,
`accessibility_label: Option<SharedString>`, `show_whitespaces=false`, `rulers: Vec<u32>`,
`min_rows/max_rows: Option<u32>`, `cursor_surrounding_lines: Option<u32>`,
`fold_ranges: Option<Vec<EditorFoldRange>>` (None=indent; `Some([])`=nothing folds),
`highlighting=true`, `completion=false`, `completion_trigger_characters: Vec<SharedString>`,
`inline_completion_delay: f64=300` (ms).

### 3.2 `EditorEvent` (`mod.rs:232-310`), 17 variants (JS `{…}` payloads)

`Change(value: SharedString)`->{value} · `SelectionChange(Vec<EditorSelection>)`->{selections},
primary last · `Focus` · `Blur` · `SearchChange(EditorSearchResult)`->{result} ·
`LineNumberPress(u32)`->{line} · `ContextMenu(EditorContextMenuEvent)`->{event}
`{position,x,y,selection?}` (`mod.rs:323-336`) · `Hover(EditorHoverEvent)`->{event}
`{position,offset,range,pagePosition,pageBounds,modifiers,diagnostics}` (`hooks.rs:45-64`,
150 ms rest delay `hooks.rs:38`) · `HoverEnd` · `TextPress(EditorTextPressEvent)`->{event}
`{position,offset,range,pagePosition,modifiers,clicks}` (`hooks.rs:71-84`) ·
`FindWithSelection(String)`->{query} · `FoldChange(Vec<EditorFoldRange>)`->{folds} ·
`CompletionRequest(EditorCompletionRequest)`->{event} `{id,offset,position,query,queryStart,trigger,character?}`
(`completion.rs:219-238`; triggers typing/character/invoked `:205-213`) ·
`CompletionAccept(EditorCompletionAcceptEvent)`->{event}`{item}` (`:243-246`, after insert) ·
`InlineCompletionRequest(EditorInlineCompletionRequest)`->{event}`{id,offset,position}` (`:253-260`) ·
`DefinitionRequest(EditorDefinitionRequest)`->{event}`{id,position,offset,range,trigger}` (`definition.rs:54-66`) ·
`CodeActionRequest(EditorCodeActionRequest)`->{event}`{range,position,bounds?}` (`definition.rs:73-82`) ·
`Scroll(Point,Size,Size)`->{offset,contentSize,size}.

### 3.3 `EditorApi` / JS `EditorRef` (`mod.rs:537-815`), 39 methods

Void: `focus()` `:559` · `blur()` `:564` · `set_value(String)` `:574` (JS `setValue`, one
undoable edit) · `edit(Vec<EditorEdit>)` `:581` · `insert(String)` `:587` (plain, at every
selection, no auto-close) · `set_selections(Vec<EditorSelection>)` `:598` ·
`run(EditorCommand)` `:603` · `replace(String)` `:610` · `fold(u32)` `:623` · `unfold(u32)` `:630` ·
`scroll_to_line(u32)` `:638` · `set_scroll_offset(Point)` `:674` · `reveal_position(EditorPosition,bool)` `:705` ·
`go_to_line(u32)` `:712` · `fold_recursive(u32)` `:720` · `unfold_recursive(u32)` `:729` ·
`fold_level(u32)` `:739` · `fold_range(EditorFoldRange)` `:744` · `set_folds(Vec<EditorFoldRange>)` `:761` ·
`show_completions()` `:767` · `present_completions(u32, Vec<EditorCompletionItem>, Option<bool>)` `:775-783` ·
`hide_completions()` `:786` · `present_inline_completion(u32,String)` `:793` · `hide_inline_completion()` `:798` ·
`present_definition_link(u32,EditorRange)` `:807` · `hide_definition_link()` `:812`.
Value-returning (sync in Rust, `Promise<T>` in JS per `editor.md` Methods):
`value()->String` `:569` · `selections()->Vec<EditorSelection>` `:592` · `replace_all(String)->EditorReplaceAll{count:u32}` `:616` (`mod.rs:315-318`) ·
`can_undo()->bool` `:645` · `can_redo()->bool` `:650` · `caret_bounds()->Option<EditorBounds>` `:656` ·
`range_bounds(EditorRange)->Vec<EditorBounds>` `:663` · `scroll_offset()->Point<Points>` `:668` ·
`visible_range()->EditorRange` `:680` · `selected_text()->String` `:685` ·
`offset_to_position(u32)->EditorPosition` `:692` · `position_to_offset(EditorPosition)->u32` `:698` ·
`folds()->Vec<EditorFoldRange>` `:755`. `EditorBounds{bounds,page_bounds}` (`hooks.rs:90-97`).
`EditorCommand` full enum (79 variants incl. case transforms, sort, selection history/expand,
paragraph/subword moves, clipboard, `showCompletions/goToDefinition/showCodeActions`):
`mod.rs:340-535`; JS string names in `editor.md` Commands table.

Data types: `EditorPosition{line,column}` (`data.rs:12-17`), `EditorRange{start,end}` (`:30-35`),
`EditorSelection{anchor,head}` (`:48-53`), `EditorSearch{query,case_sensitive,whole_word,regex,in_selection}`
(`:74-93`), `EditorSearchResult{count,current?,error?}` (`:109-118`),
`EditorDiagnostic{range,severity,message,source?,code?,code_description?,tags,related_information}`
(`:139-166`), `EditorDecoration{range,class?,style?,font_family?,font_size?,line_class?,line_style?,token?,gutter?,overview_ruler?,label?,label_class?,label_style?}`
(`:243-303`), `EditorBlock{id,line,placement,height}` (`:430-443`),
`EditorFoldRange{start_line,end_line}` (`:489-494`), `EditorEdit{range,text}` (`:510-515`),
`EditorToken` 8 variants (`:375-392`).

### 3.4 Highlighter trait and language registration

```rust
// NB/src/editor/highlighter.rs:35-79
pub trait EditorHighlighter: Send + 'static {
    fn edited(&mut self, edit: &EditorTextEdit);                 // engine thread; record only
    fn highlight(&mut self, text: &EditorText, last_line: usize, budget: Duration,
                 tokens: &mut EditorTokens) -> bool;             // job thread; false = not current yet
    fn frontier(&self) -> usize;
    fn guess(&mut self, text: &EditorText, first_line: usize, offset: usize,
             last_line: usize, tokens: &mut EditorTokens) -> bool { false } // default: no guess
}
// EditorText { rope:&Rope, len()->usize (bytes), read_line(offset,&mut String)->bool } :86-132
// EditorTextEdit { first_line, old_line_count, new_line_count, start_byte, old_end_byte,
//                  new_end_byte, start, old_end, new_end } :163-182  (points = line + BYTE column)
// EditorTokens::line(line, impl IntoIterator<Item=(Range<usize>,EditorToken)>) :212-230
// EditorToken::from_scope(scope:&str)->Option<EditorToken> :256-335
pub fn register_language(language: &'static EditorLanguage);                    // languages.rs:188
pub fn register_highlighter(language: &str,
    make: impl Fn() -> Box<dyn EditorHighlighter> + 'static);                    // languages.rs:207-210
// EditorLanguage::new(name).aliases(..).extensions(..).file_names(..).line_comment(..)
//   .block_comment(..).brackets(..).auto_close(..).word_chars(..).hard_tabs(..)
//   .tab_size(..).string_quotes(..).syntax(..).indent_after(fn).outdent(fn)     // languages.rs:50-172
```

### 3.5 Keymap and DockArea hooks

- Editor internal bindings are data tables, active only while focused (`controller.rs:524-583`):
  common (`keymap.rs:42-90`), Apple (`:94-132`), others (`:136-155`), controller commands
  (`:187-222`). Escape is bound only when there is something to collapse, else falls through
  to the page (`controller.rs:562-583`). Copy/cut bound by controller (`:557-560`); paste via
  sink `on_paste` (`view.rs:1729`). App override of an editor key requires `overFocused:true`
  bound while focused (`editor.md` Keys; `modules/nsh.md` keymap "Which binding runs").
  App-side: `keymap.bind(keystroke, handler, {when?,repeat?,passThrough?,forFocus?,overFocused?}) -> unbind`
  and `keymap.label(keystroke)` (`modules/nsh.md`); engine matching `NC/src/keymap.rs:1058-1073`.
- `DockAreaProps` (`dock_area.rs:258-372`): `layout?`, `defaultLayout?`, `locked`, `compact?`,
  `panels`, `renderPanel/renderTab/renderToolbar/renderTabBarPrefix/renderDropIndicator/renderDock/renderEmpty/renderDragPreview/renderHandle`,
  per-part `*Class/*Style`, `handleAccessibilityLabel`.
- `DockAreaEvent` (`:380-407`): `LayoutChange(layout)`, `PanelActiveChange(panel,active)`,
  `PanelRemove(panel)`, `ZoomChange(Option<panel>)`, `DockOpenChange(placement,open)`.
- `DockAreaApi` (`:410-550`): `layout()`, `addPanel(panel,placement?,size?)`, `removePanel(panel)`,
  `closePanel(panel)`, `movePanel(panel,target)`, `splitAt(group,panel,side)`, `selectPanel(panel)`,
  `selectTab(group,index)`, `toggleDock/setDockOpen/setDockSize(placement,…)`, `toggleZoom(group?)`,
  `zoomedGroup()`, `groupOf(panel)`. Invalid panel/group/index/dock = no-op + warning log.

## 4. Upstream gaps — smallest patch per gap

| # | Gap | Smallest patch (file / function) |
|---|---|---|
| U1 | No delta event; unechoed 64-copy retention in uncontrolled mode (C13-15) | (a) Stop-gap one-liner: in `Ed::report_text` (`controller.rs:1616-1624`) only push to `unechoed` when `st.echoes` is true — uncontrolled mode then retains nothing. (b) Real fix: extend `buffer::Change` (`buffer.rs:32-37`) with `new_text: String` filled where `Edit` is built (`:366-374`), thread `&[Change]` through `State::changed` callers/`report_text` (`controller.rs:1605-1630`), emit new `EditorEvent::Edit` (or extend `Change` payload). LSP needs the text, lengths alone are insufficient. |
| U2 | No composition event / `commitComposition()` (C16) | Emit `CompositionChange{composing,text}` from `Ed::composition` (`controller.rs:1059-1084`) when `st.composition` changes; add `EditorApi::commit_composition()` (`mod.rs:556`-table) that runs the existing commit path (`composition(false,"")` + held-text apply `:1070-1071`) and calls the platform input's commit via `ed.input` (`view.rs:1683`). |
| U3 | A11y: whole-doc value, no caret announcements (C17) | In `view::sink` (`view.rs:1715-1721`) return the caret's line (±context) and caret `line:column` instead of `content.text()`; optionally announce selection changes via the sink's live-region value. Avoids per-read O(file) allocation too. |
| U4 | Diagnostics/decorations wholesale re-resolve (C24) | In the two effects (`controller.rs:397-418`) keep last-applied `Vec` in `State` (pattern already used for selections, `state.rs:378-379`) and skip `resolve`/replace when equal (`EditorDiagnostic: PartialEq` `data.rs:139`; `EditorDecoration: PartialEq` `data.rs:241`). |
| U5 | `setValue` cannot clear undo (C30) | Promote test-only `Buffer::reset` (`buffer.rs:437`) to production and add `EditorApi::replace_document(String)` (or a `set_value` variant) that resets history after `State::changed` full-span handling. Document that plain `setValue` is undoable. |
| U6 | Search cap is silent; replace-all partial (C6, §2.5) | Add `truncated: bool` to `EditorSearchResult` (`data.rs:109-118`) from `Found.complete` (`search.rs:74-75`) at `State::search_result` (`state.rs:721-727`). One field. |
| U7 | `edit()` applied set unknowable (C21) | `Buffer::edit` already returns `Vec<Change>` (`buffer.rs:326-332`); return applied count (and clamped ranges) through `Ed::edit` -> `EditorApi::edit` instead of `()` (`mod.rs:581`). |
| U8 | Completion lacks `additionalTextEdits` (C32) | Add field to `EditorCompletionItem` (`completion.rs:76-102`); in `accept_completion` (`:1224-1237`) merge its edits (converted via `offset_of`) into the same `insert_completion` batch instead of a second undo step. |
| U9 | Fold normalization feedback (C34) | Add `EditorApi::fold_candidates()` returning normalized candidates from `State::fold_candidates` (`state.rs:738-750`) so the app can see what survived `normalize` (`fold_set.rs:37-59`). |
| U10 | No grammar indent hook (C35) | Add optional `EditorLanguage`-level `indent_for(prev_lines, token) -> Option<usize>` consulted by the newline command (`commands.rs` Newline/auto-indent path), defaulting to current `indent_rule` bool. Larger than others; tree-sitter adapter needs this or owns newline handling itself. |
| U11 | `edited()` thread contract undocumented (C26) | Doc-only: state in `EditorHighlighter::edited` (`highlighter.rs:36-41`) that it runs on the engine thread when no job is out, and must be O(edit). No code change. |
| U12 | Long-line slice overrun (C26) | In `Job::run`/built-in `parse_on` (`highlight.rs:1085`-area) check budget mid-line for very long lines, or document that budget-bounded lines are the caller's chunking job via `EditorText::read_line` (`highlighter.rs:114-131`). |

## 5. New risks not in the PRD (ranked)

| Rank | Risk | Why / evidence | Mitigation |
|---|---|---|---|
| R1 | Uncontrolled default retains 64 full document copies | C13/C14 (`controller.rs:1621-1624`); multiplies with tabs (R6) | U1(a) or controlled-echo default before any large-file work |
| R2 | Undo-after-reload resurrects old file content | C30 (`mod.rs:573-575`, `buffer.rs:386-433`) | U5; interim: recreate Editor on external reload (PRD alternative already listed, make it mandatory) |
| R3 | Triple O(file) per keystroke beyond `onChange`: echo string-compare (`controller.rs:455-459`), a11y value build (`view.rs:1715-1721`), resolve/sort of diagnostics on prop set (`controller.rs:397-418`) | All three run even in uncontrolled mode (a11y on read) | U1+U3+U4; measure in S4 as separate counters |
| R4 | `edited()` on engine thread blocks typing if tree-sitter reparse placed there | C26 (`highlight.rs:428-430`) | Contract: record-only `edited` (U11); parse in `highlight` job |
| R5 | Silent partial replace-all past 10,000 matches; count indistinguishable from exact 10,000 | §2.5 (`state.rs:33-34`; `controller.rs:1499-1504`) | U6; PRD find-bar must label capped results |
| R6 | DockArea mounts every tab's Editor (hidden, not unmounted) — memory scales with open tabs x R1 | C37 (`tab_group.rs:225-233`) | Price remove/`visible:false` strategy; cap via layout removal + snapshot restore |
| R7 | Token ceiling: 8 kinds; variable/operator/punctuation uncolorable via tokens | C36 (`data.rs:375-392`) | Decorations with `class` for extra classes, or upstream palette extension; reset 050 golden-test expectations |
| R8 | Fold surprises: edits unfold touched folds; crossing/duplicate LSP ranges silently dropped | C34 (`fold_set.rs:37-59,97-122`) | U9; treat LSP folding ranges as hints, re-assert folded set via `setFolds` when it matters |
| R9 | Completion replication heuristic misfires (same-line, prefix-equal empty carets only) and snippets never replicate | C33 (`completion.rs:1509-1538`) | Document; LSP multi-caret snippet expectations lowered |
| R10 | Jump-to-end shows stale colors unless `guess()` implemented (40-line fresh-state context can also mis-color block constructs) | §2.10 (`highlight.rs:63-75`) | Implement `guess` in scode highlighter or accept frontier catch-up latency |
| R11 | App shortcuts silently lose to focused Editor bindings | `controller.rs:524-560`; keymap precedence doc | Audit command registry against `keymap.rs` tables; use `overFocused` only deliberately |
| R12 | Named language can render plain with no error (syntect miss / no `highlight` feature) | C25 (`highlight.rs:157-171`) | Startup assert/log per-language syntax readiness before claiming coverage |
| R13 | Stale diagnostics linger on wrong text (marks shrink/carried, no version check) | C24 (`diagnostics.rs:79-95`) | App must re-push on version change; consider clearing on reload |
| R14 | Linux sink double-insert hazard already known upstream | `controller.rs:896-903` comment | S2 must include the emptied-sink retype case explicitly |

## 6. What the PRD says that source contradicts — blunt

1. **`setValue` does not clear undo. It is undoable, by design, in so many words**
   (`mod.rs:573-575`: "as an edit undo takes back"). `040:166-167` instructs the opposite
   for external reload. Following the PRD as written means Ctrl+Z after a reload silently
   edits the *old* file content into the new buffer. This is the single correctness bug in
   the PRD's NSH contract.
2. **The recommended default mode is the dangerous one.** `040:72-74` and `080:66` default
   to uncontrolled, while `040:44` correctly identifies that uncontrolled mode is where up
   to 64 full copies accumulate (`controller.rs:1616-1624`). Controlled echoing is what
   drains that buffer (`:460,469-475`). The PRD argues against itself; the "controlled
   only under 256 KB" rule should be inverted until U1 lands.
3. **"No API exposes UTF-8 offsets" is false** (`040:105`). The Rust highlighter API that
   `050` tells scode to build on is byte-offset based throughout (`highlighter.rs:95-182`).
   Only the TSX surface is UTF-16. Any `scode-syntax` design must budget byte<->UTF-16
   conversion at that boundary.
4. **`EditorHighlighter::edited` does not run off the engine thread** when the parser is
   idle (`highlight.rs:428-430`). `050:92` ("off the engine thread") will produce a
   tree-sitter reparse on the typing path if implemented literally.
5. **There is no indent-hint API** (`050:112-114`). The only hook is a whole-line
   `fn(&str,&str)->bool` predicate (`languages.rs:161-172`). "We supply the hint when the
   grammar is available" is not implementable against 0.9.0 without U10 or owning newline.
6. **`presentDefinitionLink` does not implement local go-to-definition** (`060:137-138`).
   It underlines the word you are hovering (`mod.rs:802-808`). Local navigation on
   press/F12 is the app's job via `revealPosition`/`setSelections`. The PRD flow would
   underline a word and go nowhere.
7. **Ref methods are not synchronous in TSX** (`040:73,169`; `080:66,76`). Value-returning
   methods return Promises (`editor.md` Methods). Every `ref.value()` in a save path is an
   await point the PRD's flowcharts ignore — including save-during-composition, which has
   no API anyway (C16/C28).
8. **"Preserved by anchors" folds are dropped on edit** (`050:110-111` vs
   `fold_set.rs:100-122`). Typing inside a folded region unfolds it. That may be fine UX,
   but it is not preservation, and S1 (`050:189`) will "discover" it as a surprise.
9. **Token classes in `050:99-101` exceed the API.** There are 8 token kinds; variables,
   operators, punctuation, constants-as-distinct-class cannot be expressed. Golden tests
   written against the PRD list cannot pass.
10. **Request-id discipline is invented** (`040:96-98`, `080:72-73`). Hover and
    code-action requests have no id; stale `present*` answers are dropped by the Editor
    itself. "Call hide on keystroke, exactly once" adds races the Editor already prevents.
11. **The delta-event ask as specified cannot work** (`040:44`): existing `Change` records
    carry ranges and lengths, not text. Shipping that ask upstream unchanged wastes the
    one M1 negotiation the PRD (correctly) wants to spend first.
12. **DockArea will not give you active+2 MRU editors for free** (`080:55-57`):
    every panel in the layout stays mounted, hidden (`tab_group.rs:225-233`). Combined
    with R1, opening many tabs in the default uncontrolled mode multiplies the 64-copy
    retention per editor. The PRD's memory story needs the removal strategy priced in.

## 7. Bottom line for the PRD editor

Verified core: rope buffer, multi-caret, coalesced undo, folds (indent + app ranges),
find/replace engine, completion/inline/definition/code-action events with editor-side
staleness, decorations/diagnostics carried through edits, Rust-side highlighter registry
with budgeted off-thread jobs, DockArea with controlled layout. That foundation supports
the PRD's "no fork in v1" bet.

Must-fix before M1 (in order): (1) correct the `setValue`-clears-undo claim and rule
external reload = recreate Editor (or U5); (2) invert the value-mode default to
echoing-controlled until U1(a)/(b) lands, and rewrite the upstream ask to carry inserted
text; (3) rewrite definition/completion flows (C31-C33), the event table (§3.2), and all
synchronous ref pseudocode to async (C20); (4) restate highlighting contracts: record-only
`edited()`, 8-token ceiling, `guess()` required, no indent hook (C26, C35, C36, §2.10).

NSH_AUDIT_DONE