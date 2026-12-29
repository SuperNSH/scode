# ADR-0006 — Single process MVP; extension host process at M4

- Status: Amended by [ARCHITECTURE-EXTENSIONS.md](../ARCHITECTURE-EXTENSIONS.md) (2026-12-22; adds Class C3 disposable out-of-process first-party services)
- Date: 2026-12-14

## Context

The editor core is NSH's Rust component inside the app; LSP servers are child processes. Splitting
buffers/UI across processes doubles state ownership and adds serialization. Extensions are untrusted
and need isolation.

## Decision

- MVP: one app process (NSH engine + Editor + our cores), plus LSP child processes and disposable Class C3 first-party service processes (`scode-pdf`, etc.) spawned on demand and killed on close ([ARCHITECTURE-EXTENSIONS.md](../ARCHITECTURE-EXTENSIONS.md)).
- M4: add `scode-ext-host` as a separate process for WASM extensions (RPC, capability facade).
- Watchdog: supervisor restarts crashed children with backoff; core never restarts silently.

## Consequences

- Fast, simple shared-memory paths; no buffer serialization.
- A core panic can take the app down; mitigated by tests, fuzzing, `catch_unwind` at FFI and a crash
  recovery flow (backups/session).
- Revisit if QuickJS/GC proves to affect typing or if extension RPC needs core-speed access.
