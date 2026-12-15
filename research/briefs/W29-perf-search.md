# W29 — `w29-perf-search` = `w29-perf-search`: scode-search to the floor

Depends on: common rules; `crates/scode-search/src/**` (4.4k lines) + tests (4.1k lines incl. the rg
differential), `docs/prd/` search sections (grep for "search" budgets in `030`, `090`, `100`),
`specs/tla/SearchCancel.tla`, `research/notes/ROOT-CORE-SUMMARY.md` §search.

Hot paths: query compile (regex / fff-search; per-search cost; caching per query string), streaming result
batches (channel batch size, per-result allocations, UTF-16/line mapping of hits), cancel latency (time from
cancel to the last row), structural search (tree-sitter parse per file: parser reuse across files, candidate
prefiltering, parallelism across 6 vCPUs, result cap), the `ignore`/gitignore walker (is the ignore stack
rebuilt per search? cost of gitignore parsing on a 100k tree), dirty-buffer overlay (does every search copy
dirty ropes to strings? cost), workspace search ordering/limit, the fff engine's own hot loops (SIMD use).
Invariants: SearchCancel (every inflight ≤ cap, cancel stops rows), the rg differential (30k queries) and the
fast-path-equivalence rule. Targets: every stated budget with margin; floors per path; a statement of the
maximum sustainable rows/s on this box with the method.
