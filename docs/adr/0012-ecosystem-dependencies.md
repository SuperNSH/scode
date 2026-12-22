# ADR-0012 — NSH ecosystem dependencies and pinning

- Status: Proposed
- Date: 2026-12-14
- Evidence: `research/nsh-ecosystem-audit.md`

## Context

The NSH ecosystem now has a full source checkout, a performance benchmark, a compatibility
harness, a production component library, GPUI forks and several SuperNSH modules. scode
should reuse what is proven and avoid carrying what it cannot license or maintain.

## Decision

| Source | Verdict | Reason |
|---|---|---|
| `longbridge/nsh` | **Depend** | Pin `=0.9.0`; CLI and crates must match; Apache-2.0 |
| `nsh-compat` | **Reference + run checks** | No release frozen yet; `cargo xtask compat` per NSH bump |
| `nsh-perf-bench` | **Reference methodology only** | **No license**; do not copy code; use the phase/metric/metadata method |
| `nsh-longbridge` | **Reference now; pin later** | Apache-2.0, no Dock/StatusBar/Editor; Tree/Command/Resizable/ScrollArea patterns; pin an exact commit when adopted, never a branch |
| `gpui-fast` | **Indirect via `nsh-platform-gpui` only** | Apache-2.0; unify 0.1.22 (NSH) vs 0.1.23 (kit) before the spike |
| `gpui-kit` | **Reference** | Apache-2.0 components; no second UI layer |
| `SuperNSH/skia` | **Defer** | MIT but +17–20 MB, forecloses stock Skia; no paragraph API |
| `SuperNSH/webgpu` | **Avoid for MVP** | Version skew; `nsh-gpu` is smaller for a minimap |
| `SuperNSH/starter` | **Reference** | Pattern mine (shell, minimap math, i18n); do not inherit scope |
| `SuperNSH/widgets` | **Avoid** | Home-screen widgets, no IDE surface |
| `rust-i18n` | **Depend `=4.2.4`** | MIT; add a reactive locale wrapper |

Rules:
- `nsh`, `nsh-base`, `nsh.lock` are pinned exact; upgrades are deliberate PRs that run
  `nsh-compat` and the S1 smoke.
- `nsh-perf-bench` numbers may be cited as **methodology evidence and measured-in-repo
  context**, never as scode baselines; its source has no license.
- GPUI spikes use NSH's `nsh-platform-gpui`; do not add `gpui-kit` or a second GPUI.
- Every new ecosystem dependency needs an entry here and a license check.

## Consequences

- The UI stays NSH-native; the only GPUI code is the backend NSH already owns.
- The component library is a reference until S7 proves it coexists with the Editor.
- No code is copied from the unlicensed perf bench; only documented numbers and method.

- 2026-12-16: NSH pin moves to `v0.10.0` (`138a434c0`) per owner decision; fork branch and measurement in ADR-0013 §Pin; bridge/toolchain deltas in `research/notes/w56-nsh010-platform.md`.
