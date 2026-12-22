# W29 — `w29-perf-ws-index` = `w29-perf-ws-index`: scode-workspace + scode-index to the floor (incl. the L6 miss)

Depends on: common rules; `crates/scode-workspace/src/**` (watcher, coalescer, encoding, save, trust),
`crates/scode-index/src/**` (fff engine, cache), tests/benches; `docs/prd/090-workspace-io.md`,
`docs/prd/100-performance.md` (first-results budget + its stated method), ADR-0010, `specs/tla/SaveWatch.tla`.

Known: 100k-file open → first rows p50 83–107 ms vs 100 ms (L6, owner item); `index_100k_warm` 272 ms p50;
quick_open p95 10.5 ms (budget 50); save 1 MB p95 9.4 ms (budget 20). Break open→first-rows into atoms on the
worst-case fixture the harness already generates: index load (format; per-`String` allocations vs an arena /
`Cow` over an mmap'd file; `serde_saphyr` vs a hand-rolled reader), the first-rows publication point,
watcher start (inotify `add_watch` per directory: count directories in the 100k fixture; `notify` backend
and config; the debouncer window), and the initial directory walk. Also measure: the coalescer's per-emission
allocations, stats-TTL and other timer wake-ups at idle (voluntary context switches over 10 s with a project
open), save strategy (temp + rename + fsync: which part costs the 9.4 ms p95), encoding detection (trivial —
prove it), gitignore matching per path, walk parallelism (threads used on 6 vCPUs), the fff engine's own hot
paths (query, glob). Invariants: SaveWatch (every on-disk change eventually observed exactly once, coalescing
rules), the duplicate-drop and overwrite-rename syntheses fixed in W25/W27 (name their tests). Targets:
open→first-rows ≤ 100 ms by the harness method with margin, or the measured floor of each atom with the
fallback (what the owner must change: budget, fixture, or fresh-vs-warm method).
