# W56 — w56-nsh010-editor: NSH 0.10 editor vs ADR-0013

| | |
|---|---|
| Task | `w56-nsh010-editor` — DONE |
| Baseline → target | `d972f1e` → `v0.10.0` (`138a434c0`, 224 commits) |
| Read | 6 `crates/nsh-base/src/editor` commits; editor/text-view/rich-editor/performance/native-pipeline/diff docs at tag + diffs; W41 3 patches; ADR-0013; PRD 040/080; W42 bridge plan; probes in `research/probes/w56-nsh010-editor/` |

## Findings — editor commits (`d972f1e..v0.10.0 -- crates/nsh-base/src/editor`)

| Commit (PR) | What it does at v0.10.0 | cite at tag |
|---|---|---|
| `c1d653b5f` (#6239) | Unifies `Ed::set_text` and controlled `take_value` replacement in `after_text_replaced`: resets selection history, completion/snippet/inline-completion sessions, empties sink, bumps text/sel/marks revs, reports derived selections/search/folds; `report_text` only on `set_text` (controlled value does not echo). "Session" = UI completion/snippet/ghost sessions, not a document identity; no document id/handle. | controller.rs:526-545, :519 (false), :1452 (true); completion.rs:1162,1366,1544; completion session reset |
| `50e8b35b2` (#6203) | Fixes panics/width-wrap corruption when replacing/inline labels split grapheme clusters: `Units` partitions labels once and segments visible text between label boundaries; `last_break` lets empty inline labels bound context without suppressing breaks; `text_break` segments from `max(row_start, context)`. Net -25 production lines, no API. | display.rs:2217-2226, :1762; line_break.rs:37; state.rs:4131+ tests |
| `722659d16` (#6116) | Adds primary-selection UTF-16 offsets and sink-relative selection rects to the Editor sink's `AccessibilityValue`, clipped to rows in view; memoizes document text by `text_rev` and selection work by `text_rev+sel_rev`. Platforms gate document mode on `text_selection.is_some()` (macOS VoiceOver, Windows UIA/help leak fixed). | hooks.rs:275-281; view.rs:1681-1715,1768-1776,1796-1815; props.rs:247-272; editor.md:529-534 |
| `7bfe3d5a7` (#6113) | Makes `row_content` slice line tokens with `partition_point`, sweep tokens/fonts/labels/decorations/tags with monotonic cursors/active lists, and lazily merge spans without per-cut allocations. Helps per-row cost of dense decorations/wrapped long lines, but does not change invalidation: rows still subscribe to `marks_rev`, bumped by every decoration update. No committed bench exists (only state.rs + tests; no performance.md entry); PR reports external 5-round microbenchmarks 1.04×–34.81× (unverified here). | state.rs:1138-1146,1229-1231,1286-1353,4131+; view.rs:1264-1271; controller.rs:450; no bench in bench.rs/performance.md |
| `91fbcc48f` (#6115) | `should_auto_close` now suppresses word-character auto-close only for `'`/`"`, so backticks auto-close after word/CJK characters (JS template tags, Markdown). Trade-off: a manually typed closing backtick after an unmatched opening word auto-closes a pair. | language.rs:93-115 |
| `72164499b` (#6082) | `vertical_origin` collapses non-extending Up/Down/PageUp/PageDown selections to the travel-direction edge with `goal: None` before moving; Shift movement keeps head/goal. Matches VS Code. RichEditor counterpart is `9715f6a47` (#6081). | commands.rs:306-317,731,753; state.rs tests |
| nsh-core/props (adjacent) | **0** commits to `editor/mod.rs` or `nsh-core/src/props.rs`: Editor props/API/commands and `AccessibilityValue` are unchanged in 0.10. `SharedString: From<Arc<str>>` already existed at d972f1e. Adjacent: `48d0e803a` (#6179) caches final text layouts across commits (`text_prepares`/`text_layout_shared`); `3aa712ef7` (#6174) aligns secure composition caret. | mod.rs:76,232-235,340,538; props.rs:255; value.rs:119; core/mod.rs:1801-1805; performance.md:2288-2317; text_edit.rs:360 |

## Overlap with ADR-0013

No `EditBatch`, `EditorDocument`, `on_edit_batch`, `text_shared` or `document_id` exists in nsh-base/nsh-core at the tag; `Change` still carries only `range`+`new_len` (buffer.rs:32-37), `Buffer::snapshot` is a layout-only rope clone (buffer.rs:132-144) and `Ed` owns `Rc<RefCell<State>>` (controller.rs:107-110). `git apply --check` against tag (transcript: `research/probes/w56-nsh010-editor/README.md`):

| W41 patch | Check result at v0.10.0 | Concept / rebase |
|---|---|---|
| 0001 EditBatch | Fails only 2 context hunks: lib.rs:288-307 export list (DiffDecoration added) and tests/base/editor.rs:15-23 imports (EditorPosition/AccessibilityValue added); buffer.rs, controller.rs (+21 offset), mod.rs clean. | Still needed for ADR-0013 step 1; no upstream delta. |
| 0002 EditorDocument | After partial 0001: same lib.rs/tests import hunks fail; buffer.rs, controller.rs (+21), mod.rs clean; test body hunk #2 applies (+12). | Still needed; wraps `Ed`/Buffer (no view-binding prop yet); no upstream shared document handle. |
| 0003 shared Arc<str> | After 0001+0002: buffer.rs, controller.rs clean (+21/+18); view.rs hunk conflicts because #6116 replaced the closure at view.rs:1681-1776. | Not redundant. Retarget `document_text` computed (view.rs:1681-1687) to `ed.text_shared()`; #6116 only reuses accessibility Arc across selection changes, while report_text still flattens separately each edit and layout-only text_rev bumps rebuild. |

## Accessibility & onChange at v0.10.0

- `report_text` still flattens per change: controller.rs:1663-1672 dedups only the same buffer version (:1667) and builds `SharedString::from(st.buffer.text())` (:1670) with no `has_listeners` gate (`Scope::has_listeners` is any-event, once.rs:55); called after edits (:690,:921) and set_text (:539). `Buffer::text` is `rope.to_string()` (buffer.rs:168-170); version increments in edit/undo/etc (buffer.rs:183-186). Controlled `take_value` skips report_text (:519) but still bumps `text_rev` in `after_text_replaced` (:535).
- The accessibility binding still rebuilds `Arc<str>` from `ed.text()` on layout-only `text_rev` bumps: view.rs:1681-1687 reads `ed.text_rev.get()` then `Arc::<str>::from(ed.text())`; `bump_text` only increments `text_rev` (controller.rs:549-551), and layout-only effects call it for tab size (:335), folding (:357), foldRanges (:387), font (:406), soft-wrap/resize (:418), plus selection-touched labels (bump_selection :556-561). Selection-only changes now reuse the computed Arc, but each edit flattens twice (report_text + document_text), and layout-only changes flatten again.
- W41 step 3: `AccessibilityValue.text` is still `Option<Arc<str>>` (props.rs:255; unchanged from d972f1e), `SharedString` gained nothing (From<Arc<str>> at value.rs:119 already existed), and platforms still receive the whole text string, not a snapshot/range-lookup handle. 0.10 moves partially toward the design by memoizing an accessibility Arc per `text_rev` and adding selection offsets/rects; immutable mount-boundary snapshot remains unbuilt.

## What else benefits an IDE (PRD 040/080, W42)

- Editor public props/commands: **none new** in 0.10 (mod.rs 0 commits); search/folds/multi-caret/IME/find/replace already existed in 0.10 docs. #6239 makes programmatic value replacement cleaner (closes completion/snippet/inline sessions, redraws marks, reports selections/search/folds) but `set_value` remains undoable (editor.md:69-72); PRD 040 §9 still needs non-undoable replace / EditorDocument.
- #6116 partially closes PRD 040 G3 (whole-document a11y still, but now document text + selection UTF-16 offsets + visible rects and platform document paths; no line context/live-region announcements). #6113 improves decorated-row cost (PRD 040 §8 diagnostics storm) but not invalidation. #6203 protects decoration labels (LSP inlay/parameter hints, Unicode graphemes) from panics. #6082/#6115 are editing parity fixes.
- RichEditor: #5151 `key_default` hand-back, #6091 indexed DecorationSet, #6080 link hit bounds, #6027 a11y content box/text hiding, #6081 vertical collapse (rich-editor.md:197-204,276-280). Not the PRD 040 code Editor and not in W42 bridge; only useful if Supercode adds rich comments/AI notes.
- TextView: #6220 streamed heading markers held, #6161 custom image controls a11y, #6105 linear search marking, #6094 TeX/streaming caches, #6177 code action hit slop (text-view.md:114-117,278-282). Useful for PRD 080 hover Markdown and AI replies; TSX props only, no W42 bridge API.
- DiffView: #6079 + #6140 add `decorations: DiffDecoration[]` (side/path/range/class/style/token/lineClass/lineStyle; diff.md:193-210; diff/mod.rs:239-272,473). Useful for source review/merge in PRD 080; TSX can pass it directly, bridge DTO only if Rust builds decorations.
- Dock/DataTable: docs unchanged `d972f1e..v0.10.0` (0 diff); existing DockArea (controlled layout, keyed panel render) fits PRD 080 workbench, DataTable not needed for code editor. nsh-core #6179 layout sharing reduces repeated equal-text layouts (Editor rows/TextView; performance.md:2288-2317, upstream fake-engine 18k→0 layouts, one run).

## Benefits Supercode

| Feature | What it gives us | ADR/PRD/wave it changes | Confidence |
|---|---|---|---|
| Rebase/pin v0.10.0 | Clean baseline with #6116/#6203/#6113/#6239 fixes; W41 patches rebase small | ADR-0013/ADR-0012 pin; W42 0c; PRD 040 | high |
| #6116 accessibility selection + document path | Screen readers read editor document/selection; Windows help no longer leaks text; visible-row rect clipping | PRD 040 G3/S6; ADR-0013 step-3 note | high (PR perf claim medium) |
| #6239 programmatic replacement cleanup | Controlled value/set_value resets UI sessions and reports derived state; less stale state on reload/rename | PRD 040 §9; W42 §3 item 6/7 | high |
| #6113 row_content linear sweep | Lower cost per decorated/wrapped visible row (LSP semantic tokens/diagnostics) | PRD 040 §8/S4; brief §4 partial | medium (external claim, no bench) |
| #6203 grapheme label boundaries | No panics/wrong wraps with labels/UTF-16 mid-grapheme (Arabic/emoji/CJK) | PRD 040 §5.4/§10 | high |
| #6082/#6115 parity | VS Code vertical selection collapse; backtick auto-close in Markdown/JS | PRD 040 §5.1/§10 acceptance | high |
| DiffView decorations #6079/#6140 | App-driven semantic colors/styles in review diffs | PRD 080 review surface (new scope); no W42 API | medium |
| TextView #6220/#6161/#6105/#6094 | Better hover markdown/AI streaming, image a11y, linear search | PRD 080 hover.tsx/S6; TSX only | high |
| Core #6179 layout sharing | Reuses final layouts for equal strings/boxes across commits (Editor rows, TextView) | PRD 100/S4; no W42 DTO | high mechanism / low measured |

## Risks / breaking

| Risk / change | Impact | Mitigation |
|---|---|---|
| Fork rebase conflicts | Patch 1/2 import diffs in lib.rs/tests (upstream DiffDecoration, EditorPosition, AccessibilityValue); Patch 3 one real view.rs hunk (#6116 rewrote a11y binding) | Rebase now; small manual edits; rerun W41 editor tests/replay; pin new commit |
| 0.10 still flattens text twice per edit + on layout-only text_rev | 10 MiB typing CPU/alloc stays; ADR-0013 step 1/3 incomplete; #6116 adds a11y Arc retention per current text_rev | Land retargeted W41 patch 3 (one Buffer Arc per version + has_listeners gate); keep step 3 snapshot on roadmap |
| #6116 changes platform a11y behavior/value | New selection offsets/rects and document-mode paths on macOS/Windows; possible Supercode S6/snapshot/a11y test changes; selection changes recompute rect work | Run S6/a11y suites; keep full-value fallback; add selection/rect assertions |
| #6239 resets sessions + extra derived events on replacement | Controlled value pausing/replacing text emits selections/search/folds and closes completion/snippet/inline state; apps relying on survival change | Update Supercode tests/expectations; W42 event batches coalesce; intentional for reload |
| #6113 not an invalidation fix; no committed bench | Rows still recompute on any marks_rev decoration update; no CI guard for PR's speedups | Treat brief §4 invalidation/DisplayMap work separate; require committed bench before claiming numbers |
| Behavior changes #6082/#6115/#6203 | Selection moves/shortcut typing/line breaks differ; backtick manual close trade-off; label splits may move wraps | Review keymap/editor compat tests; document user-visible changes |
| No editor TSX prop/command changes; DiffDecoration new export | Generated declarations change only by DiffDecoration; no breaking editor API | nsh check/types + compat; bridge DTO only if exposing DiffView decorations |
| #6179 layout cache 2×512 | Retains up to bounded layouts; upstream 18k→0 fake-engine layouts one run | Monitor workCounts/RSS; no correctness change claimed |

## For the owner

- Rebase the fork onto v0.10.0 **now: yes** — conflicts are 2 import/export hunks for patches 1/2 plus one Patch 3 view.rs hunk (retarget document_text to text_shared); production buffer/controller/mod hunks clean.
- Keep W41 step 3 (immutable snapshot) open: 0.10 only memoizes an accessibility Arc by text_rev; two flattens/edit and layout-only rebuilds remain.
- Adopt #6116 as S6 accessibility baseline (selection offsets/rects, platform document path) and add platform tests; keep full-value fallback.
- Treat #6113 as a per-row constant-factor win, not brief §4 invalidation/DisplayMap completion; require a committed bench before quoting its numbers.
- Scope DiffView decorations + TextView updates into PRD 080 hover/review; RichEditor fixes are only relevant if rich comments/AI notes enter scope.
