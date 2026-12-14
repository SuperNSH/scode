# ADR-0002 — Editor change contract: delta upstream, diff fallback

- Status: Proposed
- Date: 2026-12-14
- Deciders: lead, LSP owner, perf owner

## Context

`Editor.onChange` delivers the whole document value. Incremental LSP sync (`didChange`) needs edited
ranges; diffing the whole text per keystroke may exceed the 16 ms budget at 200k lines, and the
TSX↔Rust boundary adds a copy.

## Decision

1. **Upstream first.** File an **edit-delta event** in M1 week 1: `onChange({value, edits})` where
   each edit carries the inserted text (an `EditorEdit` shape, not the current `Change` range+len),
   plus an echo/ack so the unechoed buffer drains. Also ask for U1(a): do not retain unechoed copies
   when the app never echoes.
2. **Interim:** **echoing controlled mode is the default** (`value` fed straight back from
   `onChange`). It drains the 64-copy buffer; uncontrolled retains one full copy per keystroke and
   is allowed only after U1(a) or with a measured cap. LSP full sync is acceptable ≤ 20 MB; LSP is
   off above 20 MB and never above 100 MB. Do not build a per-keystroke diff at 10 MB.
3. If upstream is unresponsive for a milestone, **vendor `nsh-base` with the one-function patch**
   (Apache-2.0 permits it) rather than building a permanent diff layer. Reopening ADR-0001 (own
   editor) is the last resort.
4. Measure S4; thresholds are configuration and must be backed by numbers, not chosen in advance.

## Consequences

- The interim path sacrifices LSP payload efficiency on large files; correctness is preserved by
  full sync. Controlled echo costs one whole-value prop per keystroke, measured in S4.
- The verified whole-value copy and up to 64 unechoed full buffers are a **memory blocker**, not a
  micro-optimization (synthesis R3); the upstream patch must land or be vendored before 10 MB+ files.
- A short-term diff layer is acceptable only below 256 KB; it is removed when the patch lands.

## Evidence

- NSH Editor docs/source: whole-value `onChange` (research C §5.1).
- RSCode/Lapce/Zed all use deltas at the buffer level; VS Code's piece tree exposes edits
  (research A/B).
