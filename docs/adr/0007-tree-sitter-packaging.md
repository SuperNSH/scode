# ADR-0007 — Statically linked language packs

- Status: Proposed
- Date: 2026-12-14

## Context

tree-sitter grammars are C libraries with ABI/version constraints. Dynamic loading enables user
grammars but adds crash and supply-chain risk; static linking makes language packs part of the
signed binary and reproducible.

## Decision

- v1: ship six P0 language packs as statically linked Rust crates, feature-gated per pack only when
  binary size demands it.
- Queries are compiled at startup; failures disable that aspect, never crash.
- No runtime downloads of grammars; no dylib loading before P2.
- P2: user grammars via a sandboxed compiler or prebuilt signed packs, with a version compatibility
  check and a kill switch.

## Consequences

- Bigger binary, simpler runtime, better security.
- Adding a language requires a release (acceptable for v1's six).
- Grammar upgrades are code changes with golden tests.
