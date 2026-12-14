# ADR-0005 — Extension runtime: WASM first, no VS Code API in v1

- Status: Proposed
- Date: 2026-12-14

## Context

Zed and Lapce use WASM (WASI) extensions; VS Code/RSCode run full-trust JS in a separate process.
WASM gives a small, safe API and predictable resource limits; JS compat gives ecosystem breadth at
the cost of a second product (RPC, API surface, ~78 MiB host, full-trust risk).

## Decision

- v1: declarative extensions (themes/keybindings/snippets/language packs) + WASM (wasm32-wasip2)
  with a small capability-gated API, in a separate host process at M4.
- No VS Code API compatibility before M5; a spike report only.
- UI extensions (nshpkg TSX) are P2, sandboxed, host-granted, non-blocking.
- Manifest `scode.json`, signed `.scx` packages, capability consent, revocations.

## Consequences

- Smaller ecosystem at launch; much smaller attack surface and simpler API.
- wasmtime adds binary size and a host process; budgets in PRD 070.
- API versioning becomes a first-class contract; breaking changes require a major host API.
