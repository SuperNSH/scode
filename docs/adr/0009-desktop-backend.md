# ADR-0009 — Native desktop backends first; GPUI is a spike

- Status: Proposed
- Date: 2026-12-14

## Context

NSH runs on AppKit, GTK, Win32, GPUI, TUI and web. Native backends give platform text/IME and
accessibility; GPUI gives one GPU renderer but has documented differences (no blur/backdrop,
approximated canvas text, AccessKit gaps) and needs Vulkan on Linux.

## Decision

- Primary: AppKit (macOS), GTK 4 (Linux), Win32 (Windows) via NSH native hosts.
- GPUI: spike at M1 to measure text/input parity and performance; adopt only if it materially wins
  and the missing features do not affect the IDE chrome.
- Web/TUI: test/demo surfaces only; no product support.

## Consequences

- Three platform paths to test (buttons, menus, dialogs), but native quality.
- Packaging works with NSH's per-OS targets; GPUI would complicate standalone packaging.
- Perf results must be reported per backend; no single "macOS number" hides GTK regressions.
