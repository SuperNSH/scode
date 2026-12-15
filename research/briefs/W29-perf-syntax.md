# W29 — `w29-perf-syntax` = `w29-perf-syntax`: scode-syntax + scode-languages to the floor

Depends on: common rules; `crates/scode-syntax/src/**`, `crates/scode-languages/src/**` and their tests/
benches; `docs/prd/050-syntax-intel.md` (budgets), `docs/prd/100-performance.md`, ADR-0002; the two known
harness misses (`crates/scode-bench/src/scenarios.rs`, `syntax_register_pack` and `syntax_reparse_1char_1k`):
register_pack p50 23.9 ms / p95 31.2 ms vs 5 ms; reparse-1char p50 1.4 ms, p95 8.5–9.5 ms vs 8 ms (dense
`rust_lines(1000)` fixture; the acceptance probe's sparser fixture measures 1.2–7.3 ms).

Break both down to their atoms before proposing anything: per query file (`highlights`, `locals`,
`injections`, folds, brackets, indent) `Query::new` cost; `Parser` construction/reuse; parse with the
edited old tree vs fresh; `QueryCursor` reuse; whole-file vs `set_byte_range` highlight of the edited
region; `set_timeout_micros`; capture → scope mapping allocations; how source bytes reach tree-sitter
(rope chunks via `parse_with` vs a full `to_string()`); the tree-sitter crate features; `register_all`
ordering. Then measure candidate fixes in probes: lazy or parallel pack registration (wall vs CPU —
state which budget semantics change), predicate reduction in the highlight query, incremental highlight
bounded to the edited ranges, `Query`/`QueryCursor` pooling, fold/bracket queries on demand instead of per
keystroke. Equivalence is the invariant: every proposal must keep the existing
fresh-open ≡ incremental equivalence suites green (name them) and quote `rust-fast-path-equivalence`.
Targets: register_pack ≤ 5 ms or a measured floor with a written fallback; reparse p95 ≤ 8 ms on the dense
fixture with margin (say what the margin is).
