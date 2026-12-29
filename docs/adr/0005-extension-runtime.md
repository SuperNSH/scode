# ADR-0005 — Extension runtime: WASM first, no VS Code API in v1

- Status: Amended by [ARCHITECTURE-EXTENSIONS.md](../ARCHITECTURE-EXTENSIONS.md) (2026-12-22; scoped to Class C4 third-party WASM extensions)
- Date: 2026-12-14

## Context

Zed and Lapce use WASM (WASI) extensions; VS Code/RSCode run full-trust JS in a separate process.
WASM gives a small, safe API and predictable resource limits; JS compat gives ecosystem breadth at
the cost of a second product (RPC, API surface, ~78 MiB host, full-trust risk).

## Decision

- v1: declarative extensions (themes/keybindings/snippets/language packs) + WASM (wasm32-wasip2)
  with a small capability-gated API, in a separate host process at M4.
- Host runtime: **wasmtime directly** (component model, sync stores), pin `=50.0.4` and re-verify
  the API at spike; `extism`-the-crate is not adopted (core-module PDK ABI, HTTP/file defaults).
  Guests import only `scode:*` host interfaces; empty WASI context, no preopens/env/network.
- No VS Code API compatibility before M5; a spike report only.
- First-party viewers, native services, and `.nshpkg` rules are governed by [ARCHITECTURE-EXTENSIONS.md](../ARCHITECTURE-EXTENSIONS.md) (`.nshpkg` runs in the app VM with full host trust and is strictly first-party, never a third-party sandbox).
- Manifest `scode.json`, signed `.scx` packages, capability consent, revocations.

## Consequences

- Smaller ecosystem at launch; much smaller attack surface and simpler API.
- wasmtime adds binary size and a host process; budgets in PRD 070 / S8.
- Limits: fuel per call, epoch wall-clock deadline, linear memory cap (64 MiB default/256 max),
  one instance per extension; components only (no WAT).
- API versioning becomes a first-class contract; breaking changes require a major host API.
