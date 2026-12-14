# scode — agent guide

SuperCode (scode) is a dead-simple, dead-fast desktop IDE built on Native Shell (NSH).
UI in TSX, performance-critical cores in Rust crates (nshm-compatible), LSP and extensions in.
Current phase: **PRD only**. No implementation code until docs/README.md is approved.

## Non-negotiables
- Modularity: every core is a standalone Rust crate with its own benchmark; no crate owns the UI.
- Performance: every design claim must name a budget, a measurement method, and a fallback.
- Simplicity: no feature enters the MVP without a line in docs/prd/010-product-scope.md.
- Honesty: mark verified (file path / URL read) vs assumed. Never invent numbers.

## Repo map (target)
- docs/README.md — master PRD index (single entry point)
- docs/prd/ — numbered PRD chapters
- docs/adr/ — architecture decision records
- research/ — prior art + web research (inputs, not specs)
- specs/tla/ — TLA+ modules and model configs
- benchmarks/ — benchmark plans and harness code (later)
- references/ — shallow clones of prior art (gitignored, read-only)

## Writing rules
- Paths relative to repo root; cite exact files for source claims.
- Each doc starts with: status, owner, last updated, depends on.
- Tables over prose for comparisons; numbers with units and method.
- Cross-link instead of duplicating. One fact, one home.