# w69-listdir — explorer root entries ≤ 100 ms on a flat 100k folder

| | |
|---|---|
| Status | DONE — 6 rows / 0 reverted; cold first page 63.18 ms p50 / 55.76 ms min / 76.09 ms p95, warm 9.97 ms p50 / 5.77 ms min / 14.85 ms p95; W69 harness rows 2/2 PASS; whole workspace 983 passed / 0 failed |
| Owner | w69-listdir agent (orchestrator t5g) |
| Last updated | 2026-12-19 |
| Depends on | `research/briefs/W69-listdir.md`; `docs/prd/010-product-scope.md:84`; `docs/prd/090-workspace-io.md:66,185`; `docs/prd/020-ux-spec.md:64`; `crates/scode-app/src/gaps.rs:189`; `research/notes/w68-bench.md` |

Method: worktree `/home/thragg/nsh/scode-wt-w69-listdir` on `opt/w69-listdir` from `feat/root-core` HEAD `35c29df`; every shell exported `TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w69-listdir-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH CARGO_BUILD_JOBS=3`; release profile; one cargo build at a time; no `/tmp`; no `docs/` or `specs/` edits; no subagents. 100k fixtures generated under `$TMPDIR` and never committed. Numbers below are p50/min unless noted; harness uses 30 timed samples + untimed warmup (3) and records load.

## Red-first

| probe | p50 (ms) | min (ms) | p95 (ms) | load | source |
|---|---:|---:|---:|---:|---|
| W68b `list_dir_flat_100k_root` baseline | 678.5084 | 599.6966 | 722.8653 | 1.50 | `research/notes/w68-bench.md` |
| pre-change HEAD `list_dir_flat_100k_root` | 728.0656 | 657.8415 | 807.7970 | 1.47 | fresh `scode-bench --scenario list_dir_flat_100k_root --audit --json $HOME/cache/w69-listdir-baseline.json` |
| W69 cold first page before allocation removal | 112.152 | 95.534 | — | — | ignored test before names-only scan + no-alloc first page; failed 100 ms gate |
| W69 cold first page final | 63.1792 | 55.7585 | 76.0914 | 1.86 | `scode-bench --all --audit` final2 (`$HOME/cache/w69-listdir-audit-final2.log`) |
| W69 warm first page final | 9.9710 | 5.7741 | 14.8509 | 1.86 | same run (`list_dir_flat_100k_root_warm`) |

Baseline `list_dir` read the whole directory, `symlink_metadata`-ed every entry and sorted before returning; the red-first W68b quote is 678.51 ms p50 (fresh pre-change quote 728.07 ms p50, min 657.84 ms).

## Rows

| row | change | measured result |
|---|---|---|
| W69-01 | `App::list_dir_stream(project, path, opts, first: usize) -> ScodeResult<(Vec<DirEntry>, usize, ListStream)>` in `crates/scode-app/src/listdir.rs`; first page synchronous, rest owned by named `scode-list-stream` worker, `ListStream::next(n)` requests batches; `App::list_dir` keeps its signature | flat 100k cold first page (`first=200`): p50 **63.1792**, min **55.7585**, p95 **76.0914**, p99 **77.0178** ms, load 1.86 **PASS ≤100 ms**; red-first 728.07 / 678.51 ms |
| W69-02 | `DirMeta { len, modified_ms }` + `DirEntry.meta: Option<DirMeta>`; `FileSystem::visit_dir_names` reads dirent file type/name only; first page has `meta=None`, `len=0`, `modified_ms=None` and zero per-entry stats; worker fills `meta=Some` on later batches only | ignored release rows (9 samples, p50/min): cold 1k **0.719/0.676 ms**, 10k **5.377/5.118 ms**, 100k **58.900/55.058 ms** all ≤100 ms; warm 100k **12.514/10.175 ms**; first page no `symlink_metadata` |
| W69-03 | `FffIndex` owns a per-directory sorted `DirMap` built during index open; `FileIndex::dir_entries(dir)` serves warm pages without `read_dir`; fff watcher bridge applies create/modify/remove/rename events and rebuilds on rescan; cold path = W69-01; `AppConfig::with_index_fast_path(false)` selects cold path for bench/tests | warm 100k first page p50 **9.9710**, min **5.7741**, p95 **14.8509** ms **PASS ≤20 ms**; `tests/w69_listdir.rs` warm-vs-FS identity/order matches on mixed fixture (hidden/symlink/unicode/non-UTF8/gitignore/excludes) with zero `FileSystem::read_dir`/`visit_dir` calls during warm listing; watcher create/remove reflected |
| W69-04 | shared case-insensitive comparator (dirs first, Unicode `to_lowercase`, exact/raw tie-break) used by `list_dir`, cold stream and index snapshot; first page via `select_nth_unstable_by(first)` + sort of only the page (no full sort for the first page; worker sorts remaining snapshot on first `next`); `ListOpts` show_hidden/use_ignore_rules, `files_exclude` and nested gitignore `DirIgnoreMatcher` kept; existing `list_dir` order now case-insensitive per PRD 020:64 | differential test `page ∪ rest == list_dir` same order/identity on root+sub fixtures with hidden files/dirs, symlinks (dir/file/dangling), Unicode + non-UTF8 names, nested `.gitignore`, `files_exclude`, and all four ListOpts combinations (first 0/1/3/100/batch 2) |
| W69-05 | request/response `std::sync::mpsc::sync_channel(0)` rendezvous; worker produces only requested `next(n)` batches; `Drop for ListStream` closes both channels and joins the named worker | drop after first page elapsed ≤1 s and thread ended (join); `next(0)` no-op; next(7) returns 7 with second-pass meta; rest 2,990 consumed in batches of 13; no leak |
| W69-06 | harness `list_dir_flat_100k_root` now measures cold `list_dir_stream` first page (`first=200`, `with_index_fast_path(false)`), budget p95 ≤100 ms; new `list_dir_flat_100k_root_warm` measures warm index first page, budget p95 ≤20 ms; `audit.rs` budgets/notes + tiny tests updated | final2 `--all --audit`: **16/17 budget rows PASS**, W69 rows **2/2 PASS** (cold 63.1792/55.7585/76.0914, warm 9.9710/5.7741/14.8509 p50/min/p95 ms; both at load 1.86); only FAIL is pre-existing `syntax_reparse_1char_1k` p95 10.6775 > 8 (p50 1.8776, 86 outliers, load 1.07; known W68b failure); `syntax_first_highlight_cold` PASS in this run (p95 19.8088) |

## Files changed

| crate | files |
|---|---|
| `scode-workspace` | `src/fs.rs` (`FileSystem::visit_dir` / `visit_dir_names`, LocalFs/FaultInjectingFs direct dirent traversal) |
| `scode-index` | `src/lib.rs` (`IndexDirEntry`, `FileIndex::dir_entries` default `None`, `DirIgnoreMatcher` export), `src/fff_engine.rs` (`DirMap` build/sort/watcher reconciliation, warm `dir_entries`), `src/ignore_rules.rs` (new per-directory gitignore matcher stack) |
| `scode-app` | `src/listdir.rs` (new streaming API, ListStream, filters, case-insensitive order), `src/types.rs` (`DirMeta`, `DirEntry.meta`), `src/gaps.rs` (`list_dir` shared filter/order + meta, signature unchanged), `src/lib.rs` (`ListStream` export, `AppConfig::index_fast_path`), `src/state.rs` / `src/poll.rs` / `src/project.rs` / `src/intel.rs` (placeholder-complete gate + config state), `tests/w69_listdir.rs` (new) |
| `scode-bench` | `src/scenarios.rs` (`list_dir_flat_100k_root` cold `list_dir_stream` + new warm row), `src/audit.rs` (budgets/notes/tests), `src/main.rs` (scenario list/usage/self-test count) |

## Verification

- `cargo test --workspace --offline`: **983 passed, 0 failed, 9 ignored** (70 test binaries/doc-tests; full log `$HOME/cache/w69-listdir-target` run).
- `cargo test -p scode-app --test w69_listdir --offline`: **5 passed, 0 failed, 1 ignored** (differential cold, errors/empty, warm index no read_dir + names identical, watcher reconciliation, cancel/backpressure).
- `cargo test --release -p scode-app --test w69_listdir --offline -- --ignored --nocapture`: **1 passed**; quoted cold 1k/10k/100k and warm 100k rows above.
- `cargo clippy --workspace --all-targets --offline -- -D warnings`: clean.
- `cargo fmt --all -- --check`: clean.
- `scode-bench --self-test` / `cargo test -p scode-bench`: 58 passed / 0 failed (tiny 119 records; W69 tiny shapes included).
- Final `scode-bench --all --audit` (release, quiet-ish run final2, log `$HOME/cache/w69-listdir-audit-final2.log`): exit 1 solely from pre-existing `syntax_reparse_1char_1k` p95 10.6775 > 8 ms; all W69 rows PASS; JSON `$HOME/cache/w69-listdir-audit-final2.json`.
- No `docs/` or `specs/` edits. `list_dir` signature unchanged; `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, `ScodeResult<T>`, no panics on public input.

## Owner amendment text for 090 §13

```markdown
| Path | Budget |
|---|---|
| Open folder → first explorer rows (`App::list_dir_stream` first page) | ≤ 100 ms cold (filesystem path) and ≤ 20 ms p50 warm (fff index directory snapshot) on a flat 100k-entry root; harness rows `list_dir_flat_100k_root` (p95 ≤ 100 ms) and `list_dir_flat_100k_root_warm` (p95 ≤ 20 ms), first = 200 entries |
```
