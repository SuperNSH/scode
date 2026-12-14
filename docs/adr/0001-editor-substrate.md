# ADR-0001 — Editor substrate: NSH's built-in Editor

- Status: Proposed (approve at M0 gate)
- Date: 2026-12-14
- Deciders: lead, UI owner, perf owner
- Supersedes: previous draft "build scode-text rope buffer"

## Context

Research found that `nsh/base` 0.9.0 ships a Rust `Editor` component with a rope buffer (ropey),
multi-caret, undo, folding, soft wrap, find/replace, diagnostics, decorations, native input/IME, and
LSP-facing events (`onCompletionRequest`, `onDefinitionRequest`, `onHover`, `onCodeActionRequest`,
`edit()`, `presentCompletions`, UTF-16 positions). It is Apache-2.0. NSH's canvas has no paragraph
layout or hit-testing, and no Skia Paragraph API is exposed.

## Decision

Use `nsh/base` Editor as the text surface and buffer owner. scode:

- registers languages/highlighters in Rust (`register_language`, `register_highlighter`);
- wires LSP to Editor events and pushes diagnostics/decorations;
- mirrors text in `scode-doc` for diff/LSP/save/search;
- does not fork the Editor in v1, and does not build a second text engine.

## Alternatives considered

1. **Build our own rope/editor in an nshm.** Rejected for v1: duplicates a working engine, IME and
   accessibility, and delays the product by months. Revisit only if the Editor fails perf gates.
2. **Virtualized TSX Text rows.** Rejected: no caret/IME/selection model across rows, per-row
   accessibility cost, high effort.
3. **Canvas editor (Skia/WebGPU).** Rejected: no paragraph layout/hit-testing API in NSH, no Skia in
   the web target, high risk; canvas remains for minimap/overlays.
4. **`nativeComponent` per platform.** Escape hatch only: five platform implementations, manual IME,
   layout/scroll sync, packaging complexity.

## Consequences

- Faster path to M1; the Editor's own benches (200k lines) become our baseline.
- Two integration gaps become program risks: no edit-delta event, no composition event on Editor
  (ADR-0002).
- We depend on an NSH component's behavior; pin NSH 0.9.x and track upstream changes.
- Undo/selection semantics are the Editor's; our tests assert them, we do not reimplement them.

## Gate

Reopen if spike S4 shows keystroke p95 > 16 ms at 10k lines after the delta workaround, or if IME
correctness fails on two platforms. Fallback order: upstream fixes → Rust-authored Editor in nshm →
native component.
