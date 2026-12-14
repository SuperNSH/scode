# ADR-0011 — Rust core crates: ropey mirror, imara-diff, static tree-sitter, grep-searcher

- Status: Proposed
- Date: 2026-12-14
- Deciders: lead, perf owner, syntax owner
- Evidence: `research/rust-core-audit.md`, `research/rust-search-audit.md`,
  `research/rust-runtime-audit.md`

## Context

NSH's Editor owns the buffer (ADR-0001). scode still needs a mirror for diff/LSP/save, a
tree-sitter host for language packs, and a workspace search engine. The audits compared the
candidate crates by API, license, maintenance and fit; nothing was benchmarked by us yet.

## Decision

- **`scode-doc`:** `ropey = "=1.6.1"` (`simd`, `cr_lines`) as the mirror/line index/UTF-16
  layer and `imara-diff = "=0.2.0"` for diffs (already used by `nsh-base`/Helix). One rope,
  one diff engine. `crop`, `xi-rope`, VS Code piece tree and `similar` are learn-only or
  dev-oracle, not dependencies.
- **`scode-syntax`:** `tree-sitter = "=0.27.3"` + `tree-sitter-highlight = "=0.27.3"` (default
  features), with
  statically linked grammar crates per ADR-0007. Assert grammar ABI at build. `tree-house`
  is deferred to P2 (it dynamic-loads grammars); `rowan` is learn-only.
- **`scode-search`:** `grep-searcher = "=0.1.18"`, `grep-regex = "=0.1.15"`, `regex =
  "=1.13.2"`, `memchr = "=2.8.4"`, `ignore = "=0.4.35"`; fff-search is **not** the text
  search engine (its `fff-grep` is slice-only). M1 command palette uses a small MIT subsequence
  scorer over `memchr`; `nucleo-matcher = "=0.3.1"` (MPL-2.0) is deferred to M2 for symbol lists
  >500 items, after legal review. File paths stay on fff's frizbee.
- **`scode-lsp`:** `async-lsp = "=0.2.4"` (`omni-trait,tracing`, `tokio` separate) + `lsp-types =
  "=0.95.1"`, gated by G1–G3 (64 MiB frame cap, bounded 512 queue, outgoing cancel). Fallback is
  an in-house `MainLoop` + `ReqQueue`.
- **`scode-ext` (M4):** `wasmtime = "=50.0.4"` + `wasmtime-wasi = "=50.0.4"` (p2, empty
  context); `extism` rejected. No `salsa` in MVP; its gates are in the runtime audit §4.
- **`scode-native` UI strings:** `rust-i18n = "=4.2.4"` (MIT) behind a scode-owned reactive
  locale signal; `set_locale` is called only from that store.
- **MSRV:** the workspace floor is `max(nsh-base 1.97, ropey/tree-sitter requirements)` =
  **1.97**; verify at scaffold.
- No second rope/diff/fuzzy engine in the dependency graph; `cargo-deny` duplicate-major
  rule enforces it. Runtime crates follow ADR-0004/0005 and the runtime audit.
- `async-lsp`’s unbounded channel and unchecked length are closed by our transport wrapper; the
  fallback trigger is documented in ADR-0004.

## Consequences

- The mirror is a real rope (not a second editor buffer) and can answer line/UTF-16 queries
  cheaply; `imara-diff` keeps one diff semantics across NSH and scode. Cargo unifies ropey
  features with `nsh-base`'s use; verify `cr_lines` does not change NSH's line handling in S1.
- Static tree-sitter keeps runtime simple and signed; adding a language needs a release.
- Search is independent of fff's index; fff stays a quick-open dependency only.
- Nucleo (M2) adds MPL-2.0; the allowlist/notices must include it before it lands.
- All vendor claims stay out of budgets until the M1 spike measures the fixtures.