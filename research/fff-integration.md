> **Post-audit correction (2026-12-14):** crates.io `fff-search 0.12.0` exposes no `gitoxide` feature; the pin is `default-features=false, features=["ripgrep"]`. See `dependency-pin-check.md`.

# fff integration audit — how scode should depend on fff

| | |
|---|---|
| Status | Research input (not a spec); decision-ready audit for ADR-0010 |
| Owner | Track E audit (worker brief `research/briefs/E-fff-integration.md`) |
| Last updated | 2026-12-14 |
| Source | `references/fff` @ `da8cb34f65b434e052ba008011d550e750dbd044` ("chore: bump fff-mcp release artifacts to v0.12.0") |
| Depends on | `research/fff-analysis.md`, `docs/adr/0010-file-index.md`, `docs/prd/090-workspace-io.md`, `docs/prd/100-performance.md`, `docs/project-structure.md` |
| Method | Source read-only; `cargo metadata --no-deps --offline` run; no build/bench run (see §7, §10) |

Labels: **[verified]** = read in source at the cited `path:line`; **[vendor]** = claim by the fff project (README/crate docs), not re-measured; **[derived]** = arithmetic from a verified constant, method shown. Paths are relative to the scode repo root unless they start with `references/fff/`.

## 0. Decision in one paragraph

Depend on **crates.io `fff-search = "=0.12.0"`** (package name `fff-search`, lib `fff_search`) behind `scode-index` only, with **`default-features = false, features = ["ripgrep", "gitoxide"]`** — not the defaults (`ripgrep` + `libgit2`), and not `zlob` (needs Zig). Do **not** call `fff_search::log::init_tracing` or `install_panic_hook`: that is the only path that installs fff's SIGSEGV/panic hooks, so scode keeps sole ownership of crash reporting (§3). Treat LMDB as two small, disposable, per-app-state stores (frecency + query history), **not** as the file index: the file index is in-memory, with an optional rkyv `LayerSnapshot` file (§4–§5). Keep `enable_content_indexing=false` and `enable_mmap_cache=false` in v1; both are opt-in memory spends, not defaults (§9). `IgnoreIndex` fallback stays mandatory per ADR-0010.

## 1. Crate/package map

All crates are edition 2024, version `0.12.0` **[verified]** (each crate's `[package]` table; e.g. `references/fff/crates/fff-core/Cargo.toml:2-5`).

| Package (crates.io name) | Dir | Role for scode | License field | Published? |
|---|---|---|---|---|
| `fff-search` (lib `fff_search`) | `crates/fff-core` | **The dependency.** `FilePicker`, scan, watcher, fuzzy search, grep entry points, frecency/query LMDB | MIT (`Cargo.toml:5`) | Yes — in publish list (below) |
| `fff-grep` | `crates/fff-grep` | Low-level slice `Searcher`/`Sink`/`Matcher` primitives used *inside* `fff-search` grep; scode should not depend on it directly in v1 (§5.4) | MIT (`crates/fff-grep/Cargo.toml:5`) | Yes |
| `fff-query-parser` | `crates/fff-query-parser` | `QueryParser`, `FFFQuery`, `Constraint` for both path and grep queries; transitive via `fff-search`, direct dep optional for type clarity | MIT (`crates/fff-query-parser/Cargo.toml:4`) | Yes |
| `fff-c` | `crates/fff-c` | C ABI (`cdylib`/`staticlib`); irrelevant to a Rust consumer | MIT (cargo metadata) | No |
| `fff-mcp` | `crates/fff-mcp` | MCP server binary | MIT (cargo metadata) | No |
| `fff-nvim` | `crates/fff-nvim` | Neovim plugin binding; reference for call patterns only. Its `Cargo.toml` has no license field (metadata `license=None`) | — | No |
| `fff-python` | `crates/fff-python` | Python binding (`cdylib`) | — (metadata `license=None`) | No |

Publish evidence **[verified]**: `references/fff/Makefile:363` — `CRATES_TO_PUBLISH= fff-grep fff-query-parser fff-search`, published by `make publish-crates` (`Makefile:365-373`: `cargo publish -p $$crate` per crate), driven in CI by `.github/workflows/release.yaml:781-810` (`crates-publish` job, crates.io OIDC auth). No manifest sets `publish = false`, and `cargo metadata` reports `publish=None` for all seven packages — i.e. unpublished ≠ forbidden, just not in the release pipeline. **[vendor]** README links docs.rs for `fff-search` (`references/fff/README.md:801`); not re-checked online here.

MSRV: **none declared** **[verified]** — no `rust-version` in any manifest (cargo metadata: `rust_version=None` for all packages), and `references/fff/rust-toolchain.toml:1-3` pins only `channel = "stable"` (unpinned). Edition 2024 implies Rust ≥ 1.85 **[derived]** (first stable with edition2024). Consequence: scode's own MSRV is the real floor. Pin and test a floor (Rust 1.85+) in the M1 spike; do not inherit "stable" as a reproducibility strategy (`docs/project-structure.md` §9 already requires committed `Cargo.lock`, `--locked` releases).

Key transitive pins **[verified]** (`references/fff/Cargo.toml:17-53`, `Cargo.lock`): `heed 0.22.0`, `neo_frizbee 0.13.3` (no default features, `match_end_col`), `notify 9.0.0-rc.8` (**release candidate**, not stable), `fff-notify-debouncer-full 0.9.4` (a fork, `package = "fff-notify-debouncer-full"`), `ignore 0.4.33`, `globset 0.4`, `rayon 1.8.0`, `memmap2 0.9`, `rkyv 0.8.18`, `git2 0.21.0` + `libgit2-sys 0.18.7+1.9.6` when `libgit2` is on, `gix 0.81.0` when `gitoxide` is on, `zlob = "=1.8.4"` (exact pin) when on.

## 2. Feature flags

`fff-search` features **[verified]** (`references/fff/crates/fff-core/Cargo.toml:49-69`, plus cargo-metadata feature list, which also shows implicit features `gitoxide` and `mimalloc` from optional deps at `:86` and `:107`):

| Feature | Default? | Pulls in | scode decision |
|---|---|---|---|
| `ripgrep` | **Yes** | `ignore` walker + `globset` (`Cargo.toml:63`); pure Rust | **Enable. Required** — without `ripgrep` or `zlob` the crate fails to compile (`crates/fff-core/src/lib.rs:101` `compile_error!`) |
| `libgit2` | **Yes** | `dep:git2` (`Cargo.toml:54`) → workspace `git2 0.21.0, default-features=false, features=["vendored-libgit2"]` (`references/fff/Cargo.toml:29-31`): builds libgit2 C source, no TLS | **Disable.** Native C build + audit surface (ADR-0010 already leans this way). Use `gitoxide` instead |
| `gitoxide` | No (implicit, optional dep `gix 0.81`, `Cargo.toml:86`) | Pure-Rust git backend; `ScmBackend::DEFAULT` prefers it when both backends compiled in (`scm/backend.rs:18-23`) | **Enable** in place of `libgit2`. Same `git::Status`/recency surface |
| (neither git backend) | — | `ScmBackend::Disabled`: `discover()` returns `None` (`scm/backend.rs:72-76`); no git status, no git recency, no `.git` watching | Fallback shape if `gitoxide` build fails; quick-open still works, ranking loses git boosts |
| `zlob` | No | `dep:zlob` + `dep:globset` + `fff-query-parser/zlob` (`Cargo.toml:69`); Zig-compiled C glob lib, exact-pinned `=1.8.4` (`references/fff/Cargo.toml:39`); vendor note: needs “zig v0.16.0” (`src/lib.rs:9-10`) **[vendor]** | **Off in v1.** Build-time Zig dependency + C code. Revisit only with bench evidence (§7) |
| `definitions` | No | Definition classification machinery in grep (`src/grep/mod.rs:18-21` gates `classify`); comment: “Classification is controlled per grep call” (`Cargo.toml:60-61`) | **Off in v1.** scode wants definitions via LSP/ast-grep, not grep heuristics |
| `ffi` | No | “Enable C FFI exports” (`Cargo.toml:55-56`) | Off. Rust-only consumer |
| `rescan-stats` | No | Always-on in debug; release accounting for `rescan_probe` (`Cargo.toml:57-59`) | Off in product; on in bench/diagnostic builds if needed |
| `mimalloc-collect` | No | `libmimalloc-sys`, calls `mi_collect(true)` after bigram build; “Requires mimalloc to be the global allocator (linked by fff-nvim)” (`Cargo.toml:64-66`) | Off. `fff-search` itself never sets a global allocator **[verified: no `global_allocator` in `fff-core/src`]**; PRD 100 §7.7 says evaluate mimalloc by measurement before adopting |

Workspace-level trap **[verified]**: the workspace dependency for `fff-query-parser` is declared `default-features = false` (`references/fff/Cargo.toml:19`), while `fff-query-parser`'s own default is `["ripgrep"]` (`crates/fff-query-parser/Cargo.toml:17-19` area: `default = ["ripgrep"]`, `ripgrep = []`, `zlob = ["dep:zlob"]`). Transitive feature resolution therefore depends on which features *we* enable on `fff-search` (`ripgrep` forwards to `fff-query-parser/ripgrep`, `Cargo.toml:63`). Pin our direct features explicitly; do not rely on defaults composing the way the workspace's own members do.

`fff-grep` has **no features at all** **[verified]** (`crates/fff-grep/Cargo.toml:12-14`: only `bstr` + `memchr`). `fff-query-parser` benches/features are its own (§7).

## 3. Signal handler, panic hook, tracing

File: `references/fff/crates/fff-core/src/log.rs` (sole SIGSEGV handler in the Rust crates; grep-verified across `crates/`).

- **What it does (Unix).** `sigsegv::install()` registers via `signal_hook_registry::register_unchecked(libc::SIGSEGV, handler)` (`log.rs:71-76`), with the comment that the registry “chains to LuaJIT's prior handler automatically” (`log.rs:72`). The handler (`log.rs:54-69`) is async-signal-safe by design (`log.rs:53`): `write(2)` of a fixed banner to stderr and to a pre-opened log fd (`LOG_FD`, `log.rs:35`), then `libc::signal(SIGSEGV, SIG_DFL)` so the kernel kills the process instead of looping (`log.rs:65-68`). On non-Unix the module is a no-op (`log.rs:79-84`). The banner text hardcodes “fff.nvim's rust extension” and the fff GitHub issues URL (`log.rs:55-58`) — wrong branding for scode if it ever fires.
- **Panic hook (all platforms).** `install_crash_hooks()` (`log.rs:90-120`) replaces the panic hook: formats payload+location, logs via `tracing::error!`, writes a crash report to stderr and the log file (`write_crash_report`, `log.rs:12-25`), then calls the previous hook (`log.rs:116`). Gated once by `CRASH_HOOKS: OnceLock` (`log.rs:10`, `:86-88`).
- **When installed.** Only from `init_tracing(log_file_path, log_level, retain_runs)` (`log.rs:210-281`): after creating a per-session log file (`<stem>+<unix-secs>+<pid>.<ext>`, `log.rs:165-174`), it calls `sigsegv::set_log_fd`, `install_panic_hook()`, log rotation (default keep 20 runs, `log.rs:135`), leaks the tracing-appender guard (`log.rs:249-251`), and sets the **global** `tracing` subscriber (`log.rs:269-270`; repeat calls no-op, `:224-230`). Callers in-tree are only the bindings: `fff-c` (`crates/fff-c/src/lib.rs:209`), `fff-mcp` (`crates/fff-mcp/src/main.rs:232`), `fff-python` (`crates/fff-python/src/finder.rs:232`), `fff-nvim` (re-export `crates/fff-nvim/src/log.rs:3`, wrapper `src/lib.rs:887-891`, and unconditional `install_panic_hook()` at module load, `src/lib.rs:1142` — “IMMEDIATELY on module load” per its comment). **`FilePicker::new_with_shared_state`, scan, watcher and search never call it** **[verified by grep]**; the crate-docs quick start (`src/lib.rs:38-84`) works without it.
- **Can it be feature-gated/disabled?** There is **no feature flag** for it **[verified]**. For a Rust-library consumer the disable switch is simply: *never call* `log::init_tracing` / `log::install_panic_hook`. That is a convention, not a compile-time guarantee — hence the audit rule in §8 (grep our tree + a runtime self-test asserting `signal(SIGSEGV)` disposition unchanged after index init). A fork/patch to add a `no-crash-hooks` feature is the belt-and-braces option if the convention proves fragile.
- **Effect on scode's single-process crash reporting.** If never called: zero effect — no handler, no panic-hook replacement, no global tracing subscriber, no log files, no leaked appender guard. If called (e.g. by a future transitive debugging aid): scode loses its panic hook (chained, but fff writes first and adds its own formatting), gains a SIGSEGV banner via `signal-hook-registry` chaining rather than raw `sigaction`, and the process dies via reset-to-default anyway — so fff does not *suppress* crashes, it *annotates* them, with nvim-specific text. ADR-0010's condition (“feature-gated or proven benign”, `docs/adr/0010-file-index.md`) is therefore satisfiable by **proof of non-installation**, plus the checklist in §8.4. Note the SIGSEGV handler also depends on `signal-hook-registry` being linked on Unix (`Cargo.toml:112-114`) regardless of installation — inert if never registered.

## 4. LMDB / heed: schema, size, reset, locking, failures

### 4.1 What is (and is not) in LMDB

There are **two independent LMDB environments**, each opened at a caller-supplied directory path (`FrecencyTracker::open`, `dbs/frecency.rs:105`; `QueryTracker::open`, `dbs/query_tracker.rs:111`). The **file index itself is not in LMDB** **[verified]** — it is in-memory (§9), optionally persisted as an rkyv snapshot file (§5.6). PRD 090 §4's wording (“fff's LMDB under `workspaces/<hash>/index`”, `docs/prd/090-workspace-io.md`) must therefore be read as *frecency/query state*, not index storage; §8 fixes the on-disk layout.

| Env | `MAP_SIZE` / cap **[verified]** | Schema |
|---|---|---|
| Frecency (`LABEL="frecency"`, `dbs/frecency.rs:71-79`) | map 10 MiB; erase-on-open if `data.mdb` > 12 MiB. Comment: owner's db after years ≈560 KiB, ~18× headroom (GH #437) | Single unnamed DB (`MAX_DBS=0`, `open_database_safe(env, None)`, `frecency.rs:109`): key = `blake3(path_str)` 32 B (`frecency.rs:227-243`; Windows canonicalizes first), value = `SerdeBincode<VecDeque<u64>>` access timestamps (`frecency.rs:24`), ≤128/file (`:15`), 30-day window (`:14`) |
| Query tracker (`LABEL="query"`, `dbs/query_tracker.rs:89-95`) | map 10 MiB; erase-on-open if `data.mdb` > 8 MiB; `MAX_DBS=16` | 3 named DBs (`query_tracker.rs:115-117`): `query_file_associations` → `QueryMatchEntry{file_path, open_count, last_opened}` (`:16-20`); `query_history` and `grep_query_history` → `VecDeque<HistoryEntry{query,timestamp}>` (`:24-27`), ≤128/project (`:12`). Keys are blake3 hashes of `project::query` / `project` (`:144-163`) — project path is **hashed, not stored**, so rows are not enumerable without knowing the project string |

### 4.2 Open, GC, health

- Pooling: `SharedEnv::get_or_open` (`dbs/env_pool.rs:67-…`) keeps a process-wide `HashMap<PathBuf, Weak<PooledEnv>>` keyed by **canonicalized** db path; reopening the same path with a different label/map/max_dbs errors `EnvSpecMismatch` (“Use a distinct path per database”, `error.rs:48-55`). ⇒ frecency and query dirs **must differ** (§8 layout).
- Env options: `read_txn_without_tls` (NOTLS), explicit `map_size`, `max_readers` default **1024** (heed default 126; env override `FFF_LMDB_MAX_READERS`, floored at 126 — `env_pool.rs` consts/`parse_max_readers`, grep-verified), `max_dbs` only if >0.
- Stale-reader reclamation at open (`clear_stale_readers`, `env_pool.rs:122` call site) and a background GC thread `fff-lmdb-gc` (`dbs/lmdb.rs:77-108`) that purges stale frecency rows (`purge_stale_data`, `frecency.rs:89-97`) then flips a per-env health flag (`Pending→Healthy`; stuck `Pending` counts unhealthy, `lmdb.rs:38-49`). Health is exposed via `DbHealthChecker` (`dbs/db_healthcheck.rs:15-39`: path, real disk size, entry counts, healthy bool) — use it for `stats()`/diagnostics, not for control flow.
- Writes: frecency `track_access` is one write txn per call (plus optional worktree-twin path, `frecency.rs:258-332`); `MDB_MAP_FULL` on put/commit is **swallowed**: marks unhealthy, logs, returns `Ok` — the write is dropped and the db is erased on next open (`frecency.rs:300-315`). Query-tracker writes return `Err` on map-full (no such swallow at `query_tracker.rs:189-194`) — asymmetry to note in the wrapper.

### 4.3 Migration, reset, multi-process

- **No schema version, no migration code** **[verified: no version/migration symbols in `dbs/*.rs`]**; values are raw `SerdeBincode`. An upstream format change therefore surfaces as decode errors or silent misreads, not a migration path. Mitigation is ours: versioned directory names (`.../lmdb-v1/frecency`) + `destroy()` on decode failure (§8).
- **Reset** exists: `SharedDb::destroy()` (`shared.rs:531-560`) takes the tracker out, waits for env close (up to 5 s), `remove_dir_all`s the path; fails with `DbInUse` if other trackers in-process hold the pooled env (`env_pool.rs` `destroy`, holders>1). `SharedDb:: noop()` (`shared.rs:497-502`) gives a disabled store that silently ignores writes — the clean way to run without LMDB at all. **There is no per-row delete API**; "clear frecency for file X" = destroy + reopen, or ignore. PRD 090's "Clear index" command maps to: snapshot delete + both `destroy()`s (or process restart + dir delete).
- **Multi-process:** LMDB's own file locking applies (one writer at a time across processes; readers via the reader table — hence `max_readers`). In-process, heed envs are pooled (§4.2) so scode must open each path once. Open-time hazards handled upstream: `EnvAlreadyOpened` retry loop (100 × 100 ms waits on `env_closing_event`, `env_pool.rs` consts) and transient-error retries (8 × 50 ms, notably macOS races); oversized-db erase **deletes `data.mdb`+`lock.mdb` before open** (`erase_if_oversized`, `env_pool.rs`) — safe only because it runs under the pool lock in-process; with a second scode process on the same workspace this could erase under a live peer. ⇒ **single-instance app (PRD 090 §12) is a precondition for sharing these dirs**; never point two processes at one workspace state dir by design.
- **Failure modes:** corrupt/short db → decode errors per access (frecency reads degrade to score 0 via `FrecencyReader`'s `.ok()` txn, `frecency.rs:395-446`); map-full → dropped writes + erase-on-next-open; lock contention → open retries then `EnvOpen` error. All surface as our `fff_search::Error` variants (`error.rs:41-…`: `GenericDbError`, `EnvOpen`, `DbOpen`, `DbCreate`, `DbInUse`, `EnvSpecMismatch`, `RemoveDbDir`). Wrapper policy (§8): any LMDB open/decode failure ⇒ `noop` stores + one user-visible warning + continue (ranking degrades, search does not), matching PRD 090 §14 “LMDB unavailable → IgnoreIndex fallback” table row.

Disk footprint **[derived]**: ≤10 MiB mapped (`data.mdb` grows to MAP_SIZE only as written; preallocation is virtual via mmap) + `lock.mdb` per env; two envs ⇒ budget **≤24 MiB on disk** at erase thresholds (12+8 MiB caps), not PRD 090's 512 MB index cap — that cap belongs to the snapshot file if we enable it, and must be set by us (fff imposes none on snapshots, §5.6).

## 5. API surface scode needs (exact signatures)

Crate root re-exports **[verified]** (`src/lib.rs:107-…`): `pub use shared::*`, `pub use file_picker::*`, `pub use dbs::*`, `pub use grep::*`, `pub use types::*`, `pub use fff_query_parser::*`. So most types are at `fff_search::…` without submodule paths.

### 5.1 Init and scan lifecycle

```rust
// file_picker.rs:1140  (spawns background scan + watcher; watch gated by options.watch)
pub fn new_with_shared_state(
    shared_picker: SharedFilePicker, shared_frecency: SharedFrecency,
    options: FilePickerOptions) -> Result<(), Error>
// file_picker.rs:1154 — variant taking FilePickerIgnoreOptions. CAUTION: non-default
// ignore options (extra_ignore non-empty, disable_git, disable_ignore_files) ERROR
// unless feature "zlob" is on ("…requires the zlob walker").
pub fn new_with_shared_state_and_ignore_options(
    shared_picker: SharedFilePicker, shared_frecency: SharedFrecency,
    options: FilePickerOptions, ignore_options: FilePickerIgnoreOptions) -> Result<(), Error>
pub fn new(options: FilePickerOptions) -> Result<Self, Error>   // file_picker.rs:1066; sync only, NO watcher/scan thread
pub fn collect_files(&mut self) -> Result<(), Error>            // file_picker.rs:1255; synchronous walk (benches/tests)
```

`FilePickerOptions` (**`file_picker.rs:657-680`**, defaults `:683-698`): `base_path: String` (default `"."`), `enable_mmap_cache: bool = false`, `enable_content_indexing: bool = false`, `mode: FFFMode = Neovim` (`Neovim|Ai`, `file_picker.rs:74-…`; `Ai` changes decay windows + auto-tracks frecency on watcher edits — **use `Neovim`** for scode semantics), `cache_budget: Option<ContentCacheBudget> = None` (auto-sized post-scan), `watch: bool = true`, `follow_symlinks: bool = false`, `enable_fs_root_scanning/home_dir_scanning = false` (root/home bases are *rejected* with `Error::FilesystemRoot` unless enabled — good default for scode trust model), `git_recency: GitRecencyConfig = default`.

Waiting **[verified]** (`shared.rs:128-176`, 10 ms poll): `SharedFilePicker::wait_for_scan(timeout) -> bool` — walk finished only; `wait_for_indexing_complete(timeout) -> bool` — walk **and** post-scan (bigram) done; `wait_for_watcher(timeout) -> bool`; `wait_for_git_status(timeout) -> bool` (`shared.rs:348`). Progress snapshot: `get_scan_progress() -> ScanProgress{scanned_files_count, is_scanning, is_watcher_ready, is_warmup_complete}` (`file_picker.rs:1688`, struct `:2337`). Cancellation: `SharedFilePicker::cancel()` / `FilePicker::cancel()` (`shared.rs:103`, `file_picker.rs:2208`). Rescan: `trigger_full_rescan_async(&SharedFrecency)` (`shared.rs:181`, throttle §6); teardown: `picker.stop_background_monitor()` (`file_picker.rs:2213`).

Locking model to respect: `SharedFilePicker::read()/write()` return `parking_lot::RwLockRead/WriteGuard<Option<FilePicker>>` (`shared.rs:93-99`). All searches take `&self` on the picker, so they run under a **read** guard held by our wrapper for the call duration; never hold the write guard across a search. `SharedFrecency`/`SharedQueryTracker` are `SharedDb<T>` aliases (`shared.rs:564-567`) with `init(tracker)` spawning the LMDB GC thread (`shared.rs:513-526`).

### 5.2 Path search (quick open)

```rust
pub fn fuzzy_search<'q>(&self, query: &'q FFFQuery<'q>,
    query_tracker: Option<&QueryTracker>,
    options: FuzzySearchOptions<'q>) -> SearchResult<'_>          // file_picker.rs:1318
pub fn fuzzy_search_directories<'q>(&self, query: &'q FFFQuery<'q>,
    query_tracker: Option<&QueryTracker>,
    options: FuzzySearchOptions<'q>) -> DirSearchResult<'_>       // file_picker.rs:1417
pub fn fuzzy_search_mixed<'q>(&self, query: &'q FFFQuery<'q>,
    query_tracker: Option<&QueryTracker>,
    options: FuzzySearchOptions<'q>) -> MixedSearchResult<'_>     // file_picker.rs:1484
pub fn glob<'p>(&self, pattern: &'p str, options: FuzzySearchOptions<'p>) -> SearchResult<'p> // file_picker.rs:1608
```

Query parsing: `QueryParser::default()` is `QueryParser<FileSearchConfig>` (`fff-query-parser/src/parser.rs:263-267`); `parser.parse(text) -> FFFQuery` (`parser.rs:60`); or `FFFQuery::parse(text, FileSearchConfig)` (`parser.rs:34`). `FuzzySearchOptions{max_threads /*0=available_parallelism*/, current_file: Option<&str>, project_path: Option<&Path>, combo_boost_score_multiplier, min_combo_count, pagination: PaginationArgs{offset, limit=100}}` (`file_picker.rs:91-…`, `types.rs:1072-1085`). `SearchResult{items: Vec<&FileItem>, scores, match_byte_offsets, total_matched, total_files, location}` (`types.rs:1110-…`); materialize `FileItem::relative_path(&picker)` / `absolute_path(&picker, base)` (`types.rs:369-431`) into our DTO **while holding the read guard** — results borrow the picker. Empty query ⇒ frecency-sorted listing; `FFFQuery.location` (`file:12:4`) comes free. Threads: search runs on the process-wide `SEARCH_THREAD_POOL` (rayon; macOS P-core count, else all cores — `parallelism.rs:24-…`).

### 5.3 Text search (workspace grep)

```rust
pub fn grep(&self, query: &FFFQuery<'_>, options: &GrepSearchOptions) -> GrepResult<'_>  // file_picker.rs:1631
pub fn multi_grep(&self, patterns: &[&str], constraints: &[Constraint<'_>],
    options: &GrepSearchOptions) -> GrepResult<'_>                                       // file_picker.rs:1657
pub fn parse_grep_query(query: &str) -> FFFQuery<'_>  // grep/grep.rs:530; QueryParser::new(GrepConfig)
```

`GrepSearchOptions` (`src/grep/types.rs:102-140`, defaults `:152-171`): `max_file_size` (default `MAX_FFFILE_SIZE` = 10 MiB, `constants.rs:5`), `max_matches_per_file=200`, `casing: Option<Casing>` (Smart/Sensitive/Insensitive, `:10-16`; legacy `smart_case` fallback), `mode: GrepMode::{PlainText|Regex|Fuzzy}` (`:30-41`), `file_offset` + `page_limit=50` matches (soft cap: finishes current file; may return `page_limit + max_matches_per_file − 1`, `:255-257`), `time_budget_ms=0` (unlimited; counts only **after first match** unless `enforce_time_budget=true`, `:118-123`), `before/after_context`, `classify_definitions` (needs `definitions` feature for classify module), `trim_whitespace`, **`abort_signal: Option<Arc<AtomicBool>>`** (`:135-139`) — checked at file/line boundaries in `grep.rs:645` et al. There is **no streaming sink**: `grep()` returns a complete `GrepResult{matches, files, total_files_searched, next_file_count…, next_file_offset, regex_fallback_error, literal_fallback}` (`grep/types.rs:175-197`) per page. PRD 090 §5's "streaming at 30 Hz" therefore maps to *pages* (`next_file_offset` cursor) run on our IO thread, not callbacks — first-results latency is one page's scan, and cancel latency is "current file finishes" (§8 wrapper). Mode notes **[vendor+verified]**: PlainText is the fast path; Regex falls back to literal with `regex_fallback_error` set on compile failure (`grep/types.rs:190-193`); Fuzzy is “significantly slower” (`:36-40`). All modes search only indexed, non-binary, ≤`max_file_size` files.

### 5.4 The `fff-grep` crate's actual role

`fff-grep` exports only `SearcherBuilder`/`Searcher`, `Sink{Match,Finish}`, `Matcher`, `LineTerminator`, line-stepping (`crates/fff-grep/src/lib.rs:8-19`) and states “Only `search_slice` is supported — no file/reader/mmap search” (`:5`). Inside `fff-search` it is the per-slice engine under `grep_search` (imports at `grep/grep.rs:11`, `multi_pattern.rs:8`, `regex.rs:5`, `fuzzy_grep.rs:3`, `sink.rs:2`). **scode v1 needs no direct `fff-grep` dependency**; adding one later (for a custom sink over files we read ourselves) is an `IgnoreIndex`-side choice, not an fff-search requirement. This resolves the tension between ADR-0010 (“use `fff-grep`”) and `docs/project-structure.md` rule 2 (“no other crate depends on fff directly”, §3): the *grep engine* is inside `fff-search`, so `scode-index` remains the only fff-dependent crate and `scode-search` consumes our trait (§8).

### 5.5 Watch subscriptions, frecency, query tracking

```rust
pub fn watch(&self, pattern: &str, options: WatchOptions,
    callback: impl Fn(WatchId, &[WatchEvent]) + Send + Sync + 'static)
    -> Result<WatchId, Error>                                     // shared.rs:265-292
pub fn unwatch(&self, id: WatchId) -> bool                        // shared.rs:295
pub fn shutdown_watches(&self); pub fn shutdown_watches_and_wait(&self) // shared.rs:305-313
```

`WatchEvent{path: PathBuf /*absolute*/, kind: Created|Modified|Removed|Rescan|Renamed, from: Option<PathBuf>}` (`watcher/watch.rs:23-55`); `WatchOptions{ignore: Vec<String>}` (`watch.rs:57-61`). Errors before watcher ready: `WatcherDisabled`/`WatcherNotReady` (`shared.rs:282-287`) — subscribe only after `wait_for_watcher`. Delivery is on fff's own `fff-watch-callback` thread with panic catch-unwind around our callback (`watch.rs:276-292` area, `CallbackDispatcher::start`) — our callback must be non-blocking; hand off via channel.

Frecency/query writes are **caller-driven** (except AI mode): on file open call `FrecencyTracker::track_access(&Path)` (`frecency.rs:258`; `track_access_shared` for worktree twins, `:264`), then refresh the cached ranking with `FilePicker::update_single_file_frecency(&mut self, path, &FrecencyTracker)` (`file_picker.rs:1889`) under the **write** guard; optionally `QueryTracker::track_query_completion(&mut self, query, project_path, file_path)` (`query_tracker.rs:228`) so repeat queries combo-boost (`FuzzySearchOptions` combo fields). Reads for scoring are internal. If stores are `noop`, `fuzzy_search` still works (zero frecency boost) — pass the tracker guards via `shared.read()` as in the crate-docs example (`src/lib.rs:63-84`).

### 5.6 Index persistence (snapshot, not LMDB)

`LayerSnapshot` (`index/snapshot.rs:55-…`): immutable copy of one layer (files, dirs, path arena), `save(path)` atomic publish via temp+rename+`sync_all` (`snapshot.rs:110-…`), `load(path)` (`:155`), `from_bytes`/`write_to` (`:309`/`:200`), format magic `FFFRKYV4` (`:17`). `unsafe fn map(path)` (`:169`) mmaps **without validating records** — doc-hidden trust requirement: same build/platform, immutable file; avoid in v1. Picker integration: `export_layer(LayerId) -> Option<LayerSnapshot>` and `save_layer(layer, path) -> Result<u64>` (`file_picker/layer_ops.rs:499`/`:504`); `import_base(snapshot, frecency)` on `SharedFilePicker` (`shared.rs:190-201`, errors `IndexBusy` while scanning). In-tree consumers: `fff-nvim` export helper (`crates/fff-nvim/src/lib.rs:216`), `fff-c` save/load/import (`crates/fff-c/src/layers.rs:77,144,170`). **Nobody does this automatically**: there is no autosave, no staleness check, no relocation logic (paths are stored base-relative; each destination picker re-roots — `snapshot.rs:46-55` doc). scode must own: when to save (post-scan idle), validation (base path + ignore-options fingerprint + fff version must match, else discard), atomic replace (fff's temp+rename is safe to reuse), and the watcher-replay correctness question (below, §8.3 Q3). The snapshot stores no frecency scores (recomputed from LMDB on import) and no content index.

### 5.7 Walker/ignore semantics that bound the API

Ripgrep walker **[verified]** (`walk/ripgrep.rs:23-38`): `ignore::WalkBuilder` with `git_ignore/git_exclude/git_global/ignore = true`, `hidden(backend.is_none())` — i.e. hidden files are skipped only for **non-git** roots; in git roots hidden files are indexed unless gitignored. `follow_links(options.follow_symlinks)`. Non-git roots additionally get hardcoded non-code-dir overrides (`node_modules`, `target/debug`, … `ignore.rs:5-65` via `non_git_repo_overrides`, `walk/ripgrep.rs:34-38`). `_ignore_options` parameter is **unused** in the ripgrep walker (`walk/ripgrep.rs:20`) — consistent with the §5.1 guard: extra rules/disable-git are zlob-only. `.scodeignore` and user excludes (PRD 090 §3) thus **cannot** be passed to the ripgrep walker; §8.3-Q1 tracks the workaround (post-filter at the wrapper boundary for display, but files remain indexed/grep-searched — a real gap).

Watcher-side ignore filtering uses cached `WalkIgnoreRules` when present, else (git roots) the SCM repo's `is_ignored`, else (no repo) the non-code-dir substring heuristic (`background_watcher.rs:1018-1068`). `.gitignore`/`.ignore` edits trigger a throttled full rescan (`RescanReason::IgnoreFileChanged`, `background_watcher.rs:471-497` area).

## 6. Watcher semantics

Internal watcher **[verified]** (`watcher/background_watcher.rs`): `notify` + forked `notify-debouncer-full`, `NoCache`, `Config::with_follow_symlinks(false)` and `EventKindMask::CORE` only (`create_debouncer`, `:191-…`; read/open noise excluded again at `:427-440`). Debounce timeout **50 ms** with 25 ms tick (`DEBOUNCE_TIMEOUT`, `:50`) — **not** PRD 090 §3's 75 ms; accept 50 ms or document the deviation (§8.3-Q2). Platform strategy: macOS/Windows one recursive watch; Linux per-directory non-recursive watches registered in batches of 1024, giving up after 16 consecutive failures with a warning naming the `fs.inotify.max_user_watches` limit (`:258-346` area); `.git` metadata dirs watched non-recursively for status freshness (`:348-360` area). New directories found by events are registered **before** walking (race-proofing) and walked on the `fff-watcher-own` owner thread (`:127-182` area).

Event handling (`handle_debounced_events`, `:378-…`): access events skipped; `need_rescan()` (kernel overflow) ⇒ throttled full rescan unless the batch is small+known (paths <16, all non-dir, non-ignored; `:443-457`); remove vs modify disambiguated by stat (`path.exists()`), because macOS FSEvents reuses Modify(Name) (comment `:516-…`); folder-remove ⇒ whole-subtree removal. Batch overflow: >4096 affected paths (`MAX_OVERFLOW_FILES*4`, `constants.rs:22`, watcher `:565-577`) or watcher additions exceeding the 1024-slot overflow region ⇒ full rescan (`RescanReason::{EventBatchOverflow, OverflowCapacity, IndexUpdateRejected}` `:726-733`). All watcher-triggered rescans pass the throttle: ≥30 s between rescans, ≥5 min for ≥1M-file non-git indexes (`constants.rs:25-32`, `rescan_throttle.rs:28-51`) — **stale-index window is real**: within the cooldown, individual events still apply incrementally, but a throttled rescan/`IgnoreFileChanged`/kernel-loss falls through to incremental application and heals at the next admitted rescan (comments `background_watcher.rs:449-457`, `:488-497`). Explicit rescans are unthrottled and re-arm the cooldown (`shared.rs:216-236`).

Renames **[verified]**: explicit backend pairs (`Modify(Name(RenameMode::Both))` `[from,to]`, `:463-467`) win outright; otherwise remove+add pairs are matched by **unique (size, mtime)** identity (`pair_renames_by_identity`, `:1154-…` with tests `:1385-…`) — same-size+mtime collisions are *not* renamed. Landed renames collapse to one `WatchEventKind::Renamed{from}` for subscribers (`:606-711` area), carry frecency history via `copy_history` (`:758-778` area, `frecency.rs:334`), and cross-boundary moves degrade to remove+create. Public delivery (`watch.rs:478-…`): batches ≤128 events (`MAX_BATCH_EVENTS = u128::BITS`, `watch.rs:62-63`), a subscription matching either rename side receives the event, `Rescan` events are broadcast to all subscribers regardless of pattern, ignored files never delivered. Coalescing (create+delete→drop etc.) is whatever the debouncer + the stat-based classification above produce — there is no PRD-090-style rule table to mirror; our wrapper maps kinds 1:1 and must handle `Rescan` as “rebuild from index state”, per §8.

## 7. Benchmarks

Criterion (`harness=false`) **[verified]**, dev-dep `criterion 0.5` (`crates/fff-core/Cargo.toml:118`). `fff-search` benches (`Cargo.toml:16-47`): `parse_bench`, `bigram_bench`, `memmem_bench`, `glob_bench` (requires `zlob`), `grep_bench`, `layer_bench`, `definition_bench`, `fuzzy_search_bench`; plus `fff-nvim`'s `scan`, `fuzzy_search`, `grep`, `query_tracker` benches and `fff-query-parser/parse_bench`.

| Bench | Measures (fixture) |
|---|---|
| `fuzzy_search_bench` (core) | `fuzzy_search` over synthetic 1k/10k/**100k** trees (empty/short/filename/path/multipart/`*.rs`, ±current-file, 4 thr) or `$FFF_BENCH_PATH` real repo (`benches/fuzzy_search_bench.rs:7-40`, `support/mod.rs:5-…`); sample 20, measure 1–3 s |
| `grep_bench` (core) | `grep` Plain/Regex/Fuzzy on 800-file synthetic (400 match-heavy + 400 noise, ×100 lines) or `$FFF_BENCH_PATH`; full-scan opts (`page_limit=MAX`, `max_matches_per_file=0`) (`benches/grep_bench.rs:10-45`) |
| `scan_bench` (nvim crate) | full init / post-scan-only / walk-only against `$FFF_BENCH_REPO` (skips if unset), 300 s wait timeout (`crates/fff-nvim/benches/scan_bench.rs:26,127-214`) — the only walk-time bench, and it lives in the wrong crate for us |
| `bigram_bench` / `memmem_bench` / `glob_bench` / `layer_bench` / `definition_bench` / `parse_bench` | Prefilter build/query, SIMD substring, zlob glob strategies, snapshot save/load+real-repo, definition matching, query parsing |

How vendor runs them **[verified]**: `make bench-search|bench-grep|bench-definition` (`Makefile:93-100`) = `cargo bench -p fff-search --no-default-features --features zlob,libgit2 --bench <name>` — i.e. **with Zig/zlob**, not our feature set. Perf CI (`perf/README.md:15-31`): pinned FFF+VS Code checkouts on ext4/btrfs, median-of-3 on >10% move, fail-on->10%-slowdown; budget ±10% drift **[vendor process claim, perf/README]**.

Run one (scode-relevant feature set, cheap first):
```sh
cargo bench -p fff-search --no-default-features --features ripgrep,gitoxide --bench fuzzy_search_bench
cargo bench -p fff-search --no-default-features --features ripgrep,gitoxide --bench grep_bench
FFF_BENCH_PATH=/path/to/100k-tree cargo bench -p fff-search --bench fuzzy_search_bench -- --sample-size 20
```
**Not run here**: per brief (“do not run long builds”) and environment (offline crate cache incomplete — `cargo tree --offline` fails on `glidesort` not being cached; §10). No sample numbers are quoted in this audit; any number in README/PR text is vendor-labelled (§9).

## 8. Integration plan

### 8.1 Cargo.toml (only `crates/scode-index/Cargo.toml`)

```toml
[dependencies]
fff-search = { version = "=0.12.0", default-features = false, features = ["ripgrep", "gitoxide"] }
fff-query-parser = { version = "=0.12.0", default-features = false, features = ["ripgrep"] }
# fff-grep: NOT a direct dep in v1 (engine inside fff-search, §5.4). Add only for a custom sink.
```
Exact `=` pin + committed lockfile (`docs/project-structure.md` §9); upgrades are deliberate PRs re-running §8.4. No other crate names an fff crate (project-structure rule 2).

### 8.2 Wrapper trait (refines ADR-0010 sketch)

```rust
pub trait FileIndex: Send + Sync {
    fn open(root: &Path, opts: IndexOptions) -> Result<Self, IndexError>;
    fn wait_ready(&self, timeout: Duration) -> IndexReadiness; // scan/watcher/indexed separately
    fn search_paths(&self, q: &PathQuery, sink: &mut dyn FnMut(&[PathMatch])) -> Result<usize, IndexError>;
    fn search_text(&self, q: &TextQuery, abort: &AtomicBool,
                   sink: &mut dyn FnMut(&[TextMatch], next_cursor: usize)) -> Result<PageCursor, IndexError>;
    fn watch(&self, filter: WatchFilter) -> Result<WatchHandle, IndexError>; // channel-backed; fff callback adapted inside scode-index
    fn record_open(&self, path: &Path, last_query: Option<&str>);           // frecency + query tracker (§5.5)
    fn stats(&self) -> IndexStats;  // live files, dirs, arena_bytes, cache budget, LMDB health/size, rescan stats
    fn reset_persistent(&self) -> Result<(), IndexError>;                  // snapshot + destroy() both LMDBs (§4.3)
    fn close(self);
}
```
Changes from the ADR sketch, forced by §5: `search_text` is **paged + abort-flagged** (fff has no streaming sink), `wait_ready` distinguishes walk/watcher/post-scan, `record_open` is explicit (fff does not auto-track outside AI mode), and `watch` returns a handle wrapping fff's callback API (single subscription for the workspace, filter applied by us — simpler than exposing per-pattern registry semantics to `scode-workspace`).

`FffIndex::open` sequence: (1) canonicalize root, reject fs-root/home per trust policy; (2) state dir `…/workspaces/<hash-of-canonical-root>/` with `lmdb-v1/frecency`, `lmdb-v1/queries`, `snapshot-<fffver>-<ignore-fingerprint>.rkyv` (distinct paths, §4.2); (3) open trackers (failure ⇒ `noop` + warn-once, never fatal); (4) `SharedFilePicker:: default()`, `new_with_shared_state(..., FilePickerOptions{enable_mmap_cache:false, enable_content_indexing:false, mode:Neovim, watch:true, follow_symlinks:false, cache_budget: Some(ContentCacheBudget::zero() or explicit small cap)})` — decide cache budget by bench (§9), `zero()` keeps grep on transient mmaps/reads with no persistent content cache; (5) optional snapshot `import_base` **only** after fingerprint check, else fresh scan; (6) subscribe internal watch **after** `wait_for_watcher`; (7) never call `log::init_tracing/install_panic_hook` (guarded by test, §8.4). Searches hold `shared.read()` for the call and copy DTOs out (§5.2). All fff calls run off the UI/engine thread (PRD 090 §1); `catch_unwind` at the `scode-native` boundary already maps panics to `E_INTERNAL` (project-structure §5).

Fallback (`IgnoreIndex`: `ignore` walker + in-process search, no persistence) triggers, per ADR-0010/PRD 090 §4/§14: fff init error; LMDB+snapshot both failing is *not* fatal (degraded ranking) but snapshot corrupt ⇒ rescan, LMDB corrupt ⇒ `noop`; RSS over cap at 200k files (§9 gate); any §8.4 audit failure; SIGSEGV-handler self-test failure. `IgnoreIndex` shares the trait so UI/search code is engine-agnostic.

vs PRD budgets (`docs/prd/090-workspace-io.md` §13, `docs/prd/100-performance.md` §2): quick-open p95 ≤50 ms @100k warm, index ≤2 s warm @100k, grep first-page ≤1.5 s @100k, watcher batch→UI ≤100 ms (fff gives 50 ms debounce + callback thread; our channel hop is the remainder — measure). 75 ms debounce (PRD 090 §3) vs fff 50 ms: accept-and-amend PRD, or add ≤25 ms coalescing in the wrapper (Q2 below). Index cap 500k (PRD 090 §4): fff has **no** file-count cap **[verified: only the 1024 watcher-overflow rescan trigger]** — the wrapper must enforce caps by refusing/degrading above a configured count (measure first).

### 8.3 Open questions (blockers marked *)

- *Q1 `.scodeignore`/user excludes: ripgrep walker ignores `FilePickerIgnoreOptions` (§5.7); zlob accepts them but costs Zig. Options: post-filter (index still contains excluded files ⇒ grep leaks), ship zlob, or vendor a one-function patch to the walker. Needs a spike decision — this is the largest functional gap vs PRD 090 §3.
- *Q2 Debounce 50 ms (fff) vs 75 ms (PRD): amend PRD or wrapper-coalesce?
- *Q3 Snapshot correctness: import_base + watcher replay — files changed while app was closed must not be lost. fff installs watcher after post-scan (scan.rs init path); does import+watch cover the closed-period gap, or must scode re-walk mtimes? Test in spike.
- Q4 Cache budget default: `zero()` vs auto (§9) — measure grep p95 both ways @100k.
- Q5 Content indexing (bigram) on/off by repo size; its build cost lands in `wait_for_indexing_complete`, and its RAM is the §9 swing factor.
- Q6 `gitoxide` (gix 0.81) maturity/perf vs libgit2 on 500k repos; status-lag UX.
- Q7 Multi-window/multi-process same workspace: single-instance assumption (§4.3) vs NSH multi-window — confirm one index owner process.
- Q8 Snapshot format stability across fff upgrades (`FFFRKYV4`): treat as cache, never promise cross-version reads; fingerprint includes fff version (§8.2).

### 8.4 Audit checklist (gate for adopting the dep)

- [ ] `cargo tree` shows no `libgit2`/`zlob` when our features are used; build needs no Zig/cc? (gix/ffd deps may still pull C — heed/LMDB is C, audit `vendor` builds per-platform)
- [ ] Runtime self-test: SIGSEGV disposition + panic hook identity unchanged after `FffIndex::open` (§3)
- [ ] No call to `log::init_tracing` anywhere in scode (grep), tracing subscriber remains scode's
- [ ] LMDB dirs distinct, versioned, under app state (not workspace tree); reset command works; two-process test (§4.3)
- [ ] Benches (§7 cmds) recorded on reference hw: fuzzy p95 @100k, grep first page, scan build; RSS @100k/500k per §9 method
- [ ] Watch: rename/delete/overflow/throttle cases from §6 reproduced in integration tests
- [ ] License file (MIT) attribution in repo `THIRD_PARTY` notes; `cargo deny` clean

## 9. Memory / performance claims vs implementation

Vendor claims **[vendor]**: “3–9 SECONDS per ripgrep spawn vs sub-10 ms per FFF query” on a 500k-file Chromium checkout, index/startup excluded (`references/fff/README.md:1061`); “10–100× faster glob than Bun/Node” (`README.md:738`); “On a 14k-file repo… about 26 MB resident. On a 500k-file repo… expect a few hundred MB” (`README.md:1102`). The 500k sub-10 ms figure is warm-query-only and excludes scan, post-scan indexing, and git status.

What is actually resident **[verified constants; derived arithmetic]**:

| Structure | Cost | @100k files | @500k files | On by default? |
|---|---|---|---|---|
| `FileItem` table (`types.rs:281-…`; test asserts 48 B @64-bit, `:1270-1271`) | 48 B/file + `Vec` slack | 4.8 MB | 24 MB | Always |
| Dir table (`DirItem`, `types.rs:95-…`) | ~16 B/dir **[derived from layout; measure `size_of`]** | ~0.5–1 MB typ. | ~3–5 MB typ. | Always |
| Path arena: deduped 16 B chunks + `u32` index run per path (`simd_path.rs:6-8,414,456`: `arena_bytes = chunks×16 + indices×4`) | ~3 chunks/path typ. ⇒ ~30–60 B/file all-in **[derived]** | ~3–6 MB | ~15–30 MB | Always (query via `arena_bytes()`, `file_picker.rs:959`) |
| Metadata (size/mtime/git flags) | inside `FileItem` | — | — | Always |
| Content mmap cache (non-Windows `cache::Handle` per file) | `ContentCacheBudget::new_for_repo` (`types.rs:1190-…`): >50k files ⇒ ≤5000 files / ≤128 MiB counted bytes; >10k ⇒ ≤10000 / ≤256 MiB; else ≤30000 / ≤512 MiB (`constants.rs:12`); auto-sized after scan unless explicit | ≤128 MiB counted* | ≤128 MiB counted* | Cache is used by grep reads; **warmup/pre-population is disabled in code** (`scan.rs:440-442` commented out, “potentially unsafe”) — `enable_mmap_cache=true` currently only flips `has_mmap_cache()`/`need_complex_rebuild` (`shared.rs:119-124`) |
| Bigram content index (`index/bigram_filter.rs`) | Only if `enable_content_indexing=true` (default false): dense worst `5000 × ceil(n/64) × 8 B` (`:15-16` comment: 305 MB @500k, 30 MB @50k ⇒ 62.5 MB @100k), then low-density columns sparse-encoded (`:468-551` area) so resident ≪ dense worst | ≤62.5 MB dense worst | ≤305 MB dense worst | **No** |
| LMDB | §4: ≤10 MiB map/env committed pages only as written | few MiB | few MiB | Frecency/query (or `noop`) |
| Thread pools | `SEARCH_THREAD_POOL` (all/P-cores) + `BACKGROUND_THREAD_POOL` (½ cores, min 2) + watcher-owner + git-status worker + watch-callback + lmdb-gc threads (`parallelism.rs:5-…`, §6) | stack RSS ~8 MiB/thread touched | same | Always (lazy) |

\* mmap counted bytes ≠ RSS: file-backed pages are evictable and counted differently per OS; measure with the PRD-100 method (RSS + footprint, §3 of `100-performance.md`), not by summing budgets. **[derived] totals, defaults (no content indexing, cache budget `zero()` or auto):** ~15–25 MB @100k, ~60–100 MB @500k plus thread stacks and fragmentation — fits PRD-100's 220–400 MB workspace RSS envelope, but the ADR gate “RSS overhead ≤80 MB @200k” (ADR-0010) is *not* automatically met with auto cache budget @200k (≤128 MiB mmap counted) — hence `zero()`-first (§8.2) and measurement. With content indexing on, the vendor “few hundred MB @500k” is credible **[derived from bigram dense bound]**, and would breach the ADR gate — keep it off until a bench proves grep needs it. Per-file caps that do exist: grep reads ≤10 MiB/file (`constants.rs:5`), bigram builds ≤2 MiB/file (`:9`).

## 10. Verification log (this audit)

- Read in full: all `Cargo.toml`s, `src/log.rs`, `src/dbs/{lmdb,env_pool,frecency, query_tracker,db_healthcheck}.rs` (skimmed tests), `src/shared.rs`, `src/lib.rs`, `src/watcher/{watch,background_watcher}.rs` (pattern/rename/throttle sections), `src/walk/{mod,ripgrep}.rs`, `src/ignore.rs`, `src/scm/backend.rs`, `src/grep/{types,mod}.rs`, `src/index/snapshot.rs` (head), bench entry points.
- Ran: `cargo metadata --no-deps --offline` (succeeded; all 7 pkgs `0.12.0`, MIT where declared, `rust_version=None`); `cargo tree … --offline` **failed** — `glidesort` not in the local registry cache (offline env), so no resolved-tree claim is made from execution; tree facts above come from manifests+lockfile. No `cargo build/bench/test` run (brief: no long builds; zlob benches additionally need Zig). Vendor numbers are labelled **[vendor]** throughout and must be re-measured per `docs/prd/100-performance.md` §4–5 before any budget relies on them.