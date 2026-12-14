# Track D — NSH source audit v2 (worker brief)

Read-only. Write exactly one file: `research/nsh-source-audit.md`. Do not edit code or docs.

Inputs:
- `~/.cargo/registry/src/index.crates.io-*/nsh-base-0.9.0/` (editor/, desktop/dock, keymap, text, testing)
- `nsh-core-0.9.0`, `nsh-0.9.0` docs from https://nsh.dev/llms.txt (append .md)
- `docs/prd/040-editor-substrate.md`, `050-syntax-intel.md`, `060-lsp.md`, `080-ui-nsh.md`, `docs/README.md`

Job: verify every claim the PRD makes about the built-in Editor and NSH integration against source.
Produce a claim-by-claim table: claim (path:line) → source file:line → VERIFIED / WRONG / PARTIAL → fix.
Then:
1. API inventory: EditorRef methods, props, events, highlighter trait, keymap/DockArea hooks, with exact signatures.
2. Behaviour details the PRD lacks: undo grouping, multi-caret replication, fold range updates, find/replace semantics, diagnostics diffing, decoration limits, scroll/zoom, IME, a11y.
3. Upstream gaps: smallest patch for each, with file/function names.
4. New risks not in the PRD, ranked.
5. Anything the PRD says that source contradicts — be blunt.

Rules: cite file:line for every claim; no numbers without a source; no subagents; no code changes.
Aim 300–500 lines. Print NSH_AUDIT_DONE when finished.
