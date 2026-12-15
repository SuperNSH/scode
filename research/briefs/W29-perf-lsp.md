# W29 — `w29-perf-lsp` = `w29-perf-lsp`: scode-lsp to the floor

Depends on: common rules; `crates/scode-lsp/src/**` (10k lines — map it first), its tests/benches;
`docs/prd/060-lsp.md` (every budget line), ADR-0004 (async-lsp removed, in-house MainLoop),
`specs/tla/LspSync.tla` + `research/notes/ROOT-CORE-SUMMARY.md` §LspSync (the text invariant).

Hot paths to measure (p50/p95, allocs, bytes; with the mock server harness the crate already has):
didChange pipeline (debounce, incremental text sync, UTF-16 position conversion per change — ropey line
cache vs a hand-rolled scan), Content-Length framing (byte scans: `memchr`? per-byte loops? reader
capacity), JSON encode/decode of typical payloads (a 5k-diagnostics publish, a didChange, a completion
reply; `serde_json` with the workspace's `float_roundtrip` — measure what that feature costs and whether
it is needed), diagnostics → app publish coalescing, request routing (id maps, hasher, `String` keys),
cancel path, URI construction/parsing allocations per call, MainLoop idle wake-ups (timeout ticks per
second at idle — count voluntary context switches over 10 s), `wait`/`try_result` cost, writer channel and
reader thread buffer sizes, `tokio` runtime configuration (worker threads on a 6-vCPU box; `thread_keepalive`).
Invariants: LspSync (ordering, version monotonicity, cancel-vs-respond), the text invariant (the mirror's
text equals the server's text after every didChange) — name the guard for every proposal.
Targets: every PRD 060 budget with ≥ 30 % margin, idle wake-ups ≤ 1/s, and a measured floor statement per path.
