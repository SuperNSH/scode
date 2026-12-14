# Benchmarks

| | |
|---|---|
| Status | Plan (harness not built yet) |
| Depends on | [100-performance.md](../docs/prd/100-performance.md) |
| Owns | Harness, fixtures, metrics, result schema, thresholds |

## 1. Goals

- Reproduce the budget table in PRD 100 on real hardware, from a clean build.
- Catch regressions per crate before they reach the app.
- Keep results comparable: same fixtures, same method, committed config.

## 2. Harness layers

| Layer | Tool | Output |
|---|---|---|
| Micro | Divan (`cargo bench`) | ns/op, bytes, allocations |
| Instruction | iai-callgrind | Ir counts, cache misses |
| Editor diff | custom + `scode-doc` | µs per change, MB/s |
| Index/search | custom | p50/p95 query, index build, RSS |
| App | `scode-bench` + NSH test driver | frame traces, startup, memory, keystroke |
| Process | hyperfine | wall time to marker |

## 3. Fixtures

- Synthetic large files: 1k/10k/100k/1M lines, 10/100 MB, long lines, CJK/emoji, CRLF.
- Workspaces: 10k, 100k, 500k files; deep trees; ignored dirs; symlink loops.
- Real repos: `vscode`, `zed`, `rust` at pinned commits (scripts fetch, not committed).
- Editing traces: `josephg/editing-traces` replay.
- LSP: mock server (scripted latency/errors), rust-analyzer, tsserver.
- fff: its own fixtures where MIT allows, attributed.

## 4. Scenarios

1. Startup: cold/warm, with/without workspace, 100 tabs.
2. Typing: 1 char, paste 1 KB, multi-cursor 1k, undo storm.
3. Scroll: 10k/100k lines, syntax on/off, diagnostics 5k.
4. Open: 1/10/100 MB, binary, huge single line.
5. Quick open: 1/3/5 char queries on 100k/500k files; cold index vs warm.
6. Search: literal/regex on 100k files; no results vs many; cancel mid-run.
7. Structural: 20 patterns x 6 languages; rewrite dry-run/apply.
8. LSP: didChange batches, completion/hover/definition latency, 5k diagnostics.
9. Save/reload: 1/10 MB, conflict path, watcher storm.
10. Extension: host start, 10 calls, fuel kill, restart.
11. RSS: 10 MB file + 50k-file workspace + LSP, idle after 60 s (nightly only).

## 5. Metrics and budgets

- Latency p50/p95/p99 (ms), throughput (ops/s, MB/s), RSS (MB), allocations, Ir counts.
- Budgets and gates: PRD 100 §2/§5. Every metric maps to one scenario and one fixture.

## 6. Result format

```json
{
  "schema": 1,
  "commit": "abc123",
  "date": "2026-12-14T10:00:00Z",
  "machine": {"id": "m1-8c", "cpu": "Apple M1", "ram_gb": 16, "os": "macOS 27"},
  "build": {"profile": "release", "lto": "thin", "pgo": false, "features": []},
  "scenario": "keystroke_10k",
  "metric": "keystroke_to_paint_ms",
  "fixture": "10k-rust",
  "unit": "ms",
  "samples": [11.8, 12.1, 12.4],
  "p50": 12.1,
  "p95": 12.4,
  "p99": 12.4,
  "method": "docs/prd/100-performance.md#3-definitions"
}
```

This is the same `schema: 1` shape as `docs/prd/100-performance.md` §3; do not introduce a second
shape. Stored in `benchmarks/results/<machine>/<date>-<commit>.json`; a script renders a markdown
table per release. Raw traces stay in CI artifacts (30 days).

## 7. Commands

```sh
cargo bench -p scode-doc
cargo bench -p scode-index
cargo bench -p scode-search
cargo bench -p scode-lsp
./benchmarks/scripts/app.sh --fixture 10k-rust --scenario typing
./benchmarks/scripts/startup.sh --runs 50
./benchmarks/scripts/index.sh --files 100000
```

## 8. CI policy

- PR: Divan ±5% statistical gate, iai ±2% instructions, 10k typing smoke.
- Nightly: full budgets on dedicated macOS + Linux runners, 30 runs.
- Release: all hard-fail budgets, signed report.
- Noise: fixed CPU quota, medians, retries only for infrastructure errors (reported).

## 9. Honesty rules

- No feature-disabled builds, no debug builds, no fixture swaps, no p50-only reports.
- Report the machine, build flags, and method link with every number.
- Vendor claims (fff, NSH, RSCode) are marked "claimed" until reproduced here.