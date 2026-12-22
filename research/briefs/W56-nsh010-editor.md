# W56 — `w56-nsh010-editor`: the editor in NSH 0.10 vs our ADR-0013 work

Depends on: W56 common; `crates/nsh-base/src/editor/**` at `v0.10.0` vs `d972f1e`; `docs/dev/editor.md`,
`docs/dev/text-view.md`, `docs/dev/rich-editor.md`, `docs/dev/performance.md`, `docs/dev/native-pipeline.md` (diffed);
`research/probes/w41-nsh/patches/` (our three patches: EditBatch publication, EditorDocument, shared `Arc<str>` per content version).

1. **Every editor commit** `d972f1e..v0.10.0 -- crates/nsh-base/src/editor` (6) and the nsh-core/props commits that touch
   the editor (accessibility value, props): what each does, with `file:line` at the tag. In particular dissect
   `c1d653b5f editor: Reset sessions and report derived state on programmatic text replacement (#6239)` — what is a
   "session" here, what "derived state" is reported, is it a document/session identity we can hang a shared document on?
   And `7bfe3d5a7 Slice row tokens and sweep active styles linearly in row_content (#6113)` — does it address the
   brief's §4 (`row_content`/decoration invalidation)? Measure if a bench exists.
2. **Overlap with ADR-0013.** Does 0.10 ship anything resembling `EditBatch` (mutation-site deltas), a document
   handle shared by views, or a content-version-shared `Arc<str>`? (grep `EditBatch`, `delta`, `on_change`, `text_rev`,
   `report_text`, `document`.) For each of our three patches: does it still apply conceptually (which hunks/lines
   moved; `git apply --check` against the tag), is it now redundant, or does it conflict with new upstream code?
3. **Accessibility & onChange in 0.10**: does `report_text` still flatten per change? does the accessibility binding
   still rebuild `Arc<str>` from `ed.text()` on layout-only `text_rev` bumps? (`view.rs`, `controller.rs`,
   `buffer.rs` at the tag — quote lines.) The W41 step-3 design (immutable snapshot for accessibility): does 0.10
   move in that direction (`AccessibilityValue.text` type, `SharedString` from `Arc<str>`)?
4. **What else benefits an IDE**: new editor props/commands (search, folds, multi-cursor, IME, `diff.md`,
   `rich-editor.md`, `text-view.md`, `data-table.md`, `dock.md`) — list what Supercode's PRD 040/080 could use and
   what the bridge plan would expose.
Deliver the benefits/risks tables per the common brief; "For the owner" must state whether to rebase the fork onto 0.10
now (yes/no, with the conflict list).
