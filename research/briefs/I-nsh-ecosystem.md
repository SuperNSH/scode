# Track I — NSH ecosystem deep audit

Read-only. Write exactly one file: `research/nsh-ecosystem-audit.md`.

Repos (cloned, shallow): `references/nsh`, `references/nsh-compat`, `references/nsh-perf-bench`,
`references/nsh-longbridge`, `references/gpui-kit`, `references/gpui-fast`, `references/rust-i18n`,
`references/skia`, `references/webgpu`, `references/starter`, `references/widgets`.

Job: mine the NSH ecosystem for things scode should adopt. Answer with file:line evidence:
1. NSH repo map: crates, examples, tests, benches, docs; what the `Editor` depends on and how it is
   tested/benchmarked (`nsh-perf-bench` is likely the real harness — read it completely).
2. `nsh-perf-bench`: scenarios, metrics, baselines, methodology; can scode reuse it directly?
3. `nsh-compat`: what API is frozen, how they test compatibility; anything scode must pin.
4. `gpui-fast` (Apache-2.0) vs `gpui-kit`: can scode use either as a Rust UI layer inside/alongside
   NSH? License, maturity, retained-mode design, performance claims, integration cost.
5. SuperNSH `skia`, `webgpu`, `starter`, `widgets`: nshm conventions, canvas APIs, component patterns,
   reusable code for an editor view/minimap/overlay; license and build cost.
6. `nsh-longbridge`: production component library patterns (dock, lists, status, menus); what to
   borrow or depend on.
7. `rust-i18n`: use for scode i18n? API, load model, limitations.
8. Per repo: license, version, last activity, whether to **depend / vendor / reference / avoid**.
9. Concrete PRD/ADR changes: exact docs to edit and what to say.

Rules: no edits outside this file; no subagents; cite file:line; label claims vs measurements.
Aim 350–550 lines. Print NSH_ECO_DONE when finished.
