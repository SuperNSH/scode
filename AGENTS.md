# scode — agent guide

SuperCode (scode) is a dead-simple, dead-fast desktop IDE built on Native Shell (NSH).
UI in TSX, performance-critical cores in Rust crates (nshm-compatible), LSP and extensions in.
Current phase: **PRD complete; M1 gated**. Write implementation code only when
`docs/START-HERE.md` says `Approved: yes`. Otherwise work on docs/research/spikes only.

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

## Execution
- Read `docs/START-HERE.md` first; tasks are in `tasks/M1.md`, one task per branch/PR.
- Run the task's commands before reporting; attach numbers for hot paths.
- Do not edit `docs/` without an ADR or an explicit owner decision.
- References are on usr1 under `references/` (gitignored); a fresh clone must fetch what it needs.

## Writing rules
- Paths relative to repo root; cite exact files for source claims.
- Each doc starts with: status, owner, last updated, depends on.
- Tables over prose for comparisons; numbers with units and method.
- Cross-link instead of duplicating. One fact, one home.