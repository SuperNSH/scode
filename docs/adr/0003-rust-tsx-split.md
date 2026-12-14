# ADR-0003 — Rust cores, TSX shell, thin nshm boundary

- Status: Accepted
- Date: 2026-12-14

## Context

NSH mixed apps put TSX on QuickJS and Rust in nshm crates. Core logic must be benchmarkable without
a UI, and must not inherit NSH types.

## Decision

- UI, layout and interaction: TSX (`src/`).
- Every performance-critical or stateful core: a pure Rust crate in `crates/` with its own bench:
  `scode-proto`, `scode-doc`, `scode-index`, `scode-search`, `scode-syntax`, `scode-lsp`,
  `scode-workspace`, `scode-ext`.
- `ext/scode-native` is the only crate that depends on `nsh-core`/`nsh-base`; it exposes typed
  modules/classes to TSX and contains no business logic.
- Dependency direction: UI → native → cores; cores never depend on each other cyclically; `scode-doc`
  and `scode-proto` are leaves.

## Consequences

- Cores can be tested and benchmarked in plain `cargo test`/Divan, with no window.
- FFI calls must be coarse (batches/pages); per-keystroke JS↔Rust calls are forbidden by design.
- Code generation (`.nsh/types`) is the contract; doc comments on Rust types become TS docs.
