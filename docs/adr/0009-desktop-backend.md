# ADR-0009 — Desktop backend: GPUI Fast is a first-class candidate

- Status: Proposed (revised after `nsh-perf-bench` evidence)
- Date: 2026-12-14
- Supersedes: "native backends first; GPUI is a spike"

## Context

NSH runs on AppKit, GTK 4, Win32, GPUI, TUI and web. Native backends give platform text/IME and
accessibility. GPUI Fast (Apache-2.0, `longbridge/gpui-fast`, the retained-mode fork NSH embeds)
draws one element tree on the GPU and avoids one native widget per node.

`longbridge/nsh-perf-bench` measured the same NSH app on Linux native (GTK/GSK/Pango) and GPUI Fast
(2026-10-21, i7-13700KF + RTX 3060 Ti, Hyprland, one run unless stated):

| Workload | Native GTK | GPUI Fast |
|---|---:|---:|
| 20,000 quote updates/s, CPU | 73–78% | **~27%** |
| 1,000 animated boxes, CPU | 40–52% | **~15%** |
| Switch tab into a 150-row list, p50 | 22.2 ms | **~5 ms** |
| Filter 50k rows, p50 | 9–13 ms | **2.3 ms** |
| Idle CPU | **0.3%** | 0.6% |

Cause: on native, ~67% of engine-thread samples are Pango text measurement, and the GTK main thread
snapshots one widget per node. This is exactly the shape of an IDE with live diagnostics, search
results and a tree. macOS native was not measured (the benchmark only claims Linux results).

## Decision

- **No hard-coded native default.** The backend is chosen per OS after S1/S4:
  - **Linux and Windows:** GPUI Fast is the leading candidate; Vulkan/DX12, one renderer, measured
    2.5–3× lower CPU and 4–10× faster mounting on update-heavy workloads.
  - **macOS:** AppKit remains the candidate for CoreText/IME quality until S1 measures update-heavy
    chrome and the Editor; if native is >2× slower on the S4 viewport workload, switch to GPUI.
- GPUI Fast is used only through `nsh-platform-gpui` (Apache-2.0), never as a second UI layer.
  NSH pins 0.1.22 while gpui-kit pins 0.1.23; unify before the spike. Do not vendor unless a fix
  is needed.
- The S1 gate checks input/IME, accessibility (AccessKit), menus, file dialogs and packaging parity
  per backend; the S4 gate checks keystroke/frame/mounting budgets. A backend that fails either is
  out, regardless of CPU.
- Web/TUI remain test/demo surfaces only.

## Consequences

- One renderer for Linux/Windows reduces per-OS widget work; macOS may still use native text.
- GPUI standalone packaging is not the same as a native `.app`/`.deb`; a small GPUI host may be
  needed for packaged builds. Price this in M1 if GPUI wins.
- Accessibility and IME parity become explicit gates, not assumptions.
- Report perf per backend and per OS; never mix GTK and GPUI numbers.