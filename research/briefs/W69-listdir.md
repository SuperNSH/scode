# W69 — Explorer root entries ≤ 100 ms on a flat 100k folder (PRD 010 F-02 :84, 090 :66, 020 :64)

| | |
|---|---|
| Status | active |
| Owner | w69-listdir agent (orchestrator t5g) |
| Last updated | 2026-12-17 |
| Depends on | `docs/prd/010-product-scope.md:84` ("folder with 100k files shows root entries ≤ 100 ms, full tree lazily"), `docs/prd/090-workspace-io.md:66` ("first root entries appear …"), `docs/prd/020-ux-spec.md:64` ("root entries stream in: dirs first, then files, case-insensitive"), `crates/scode-app/src/gaps.rs:189` (`list_dir`), harness row `list_dir_flat_100k_root` (678 ms p50, no budget), owner decision #43 |

## Why
`list_dir` today reads the whole directory, stats every entry and sorts before returning anything: a flat
100k-entry root costs 678 ms (p50, W68b). The PRD promises the first entries within 100 ms.

## Rows
| row | change | bound / red-first |
|---|---|---|
| W69-01 | **Streaming listing API**: `list_dir_stream(project, path, opts, first: usize) -> (first_page: Vec<DirEntry>, total_hint, ListStream)` — returns the first page as soon as `first` entries are read; the stream yields the rest in batches on a worker thread; the UI concatenates | first page (dirs first, case-insensitive) for a flat 100k root **≤ 100 ms cold** (quote p50/min); red-first: current `list_dir` quoted at ~678 ms |
| W69-02 | **No per-entry stat on the first page**: use the directory entry's file type (`FileType` from dirent where the FS provides it; stat only for symlinks/unknown types); `size`/`mtime` are filled by an optional second pass (`DirEntry.meta: Option<…>`), never on the first page | first page cost independent of entry count: 1k, 10k, 100k roots all ≤ 100 ms; quoted |
| W69-03 | **Index-backed fast path**: when the fff index is warm for that directory, the page is served from the index (no `read_dir` at all) and reconciled against the watcher; cold path = W69-01 | warm path ≤ 20 ms p50 at 100k; test: listed names identical between index path and FS path on the fixture |
| W69-04 | **Correct ordering without a full sort**: "dirs first, then files, case-insensitive" — the first page must respect it: read until either `first` dirs are found or the directory is exhausted, then continue with files; keep `ListOpts` filters/excludes and `files_exclude` semantics | differential test: page ∪ rest == `list_dir` output (same order) on mixed fixtures incl. hidden files, symlinks, unicode names |
| W69-05 | **Cancellation + backpressure**: dropping the stream stops the worker; the UI can request `next(n)`; no unbounded buffer | test: drop after first page → thread ends within 1 s, no leak |
| W69-06 | Harness row `list_dir_flat_100k_root` gets the budget (first page ≤ 100 ms) and a `list_dir_flat_100k_root_warm` row (≤ 20 ms) | 12/12 expected on the quiet final run |

## Verification
`crates/scode-app` tests + `tests/w69_listdir.rs` (differential vs `list_dir`, ordering, symlink/hidden/unicode,
cancel), `--ignored` perf rows for 1k/10k/100k cold and warm, clippy, fmt, whole workspace at the HEAD total +
new with 0 failed.

## Rules
- Worktree `../scode-wt-w69-listdir` on `opt/w69-listdir` from `feat/root-core` HEAD.
- `export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w69-listdir-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH` in every shell; wait for >= 3 GiB free before cargo; `CARGO_BUILD_JOBS=3`; never two cargo builds at once; never `/tmp` (generate the 100k fixture under `$TMPDIR`).
- No `docs/` or `specs/` edits. No subagents. `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, no panics on public input, `ScodeResult<T>`; existing `list_dir` keeps its signature (UI contract).

## Deliverable
`research/notes/w69-listdir.md` with red-first quotes, numbers (p50/min, method), owner amendment text for 090 §13.
Commit on `opt/w69-listdir`; then exactly: `hc send t5g 'w69-listdir: DONE <n_rows>/<n_reverted> first page <ms> ms cold / <ms> ms warm <headline>'`.
