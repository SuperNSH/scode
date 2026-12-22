# Brief W5-index — `crates/scode-index`

Worktree: `/home/thragg/nsh/scode-wt-w5-index` (branch `opt/w5-index`).
Scope: `crates/scode-index/**` only (+ report `research/notes/W5-index.md`).

## Environment (headless VM "usr1")
- `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"` in every shell (cargo and hc live there).
- **Private target dir, never `/tmp`** (small tmpfs): `export CARGO_TARGET_DIR=$HOME/cache/w5-index-target` for every cargo command. Fixture trees and LMDB state go under `$HOME/cache/w5-index-fixtures`, never `/tmp`.
- `references/` clones live ONLY in the main checkout at `/home/thragg/nsh/scode/references/<name>` (gitignored, absent in your worktree). **Authoritative fff API**: `~/.cargo/registry/src/*/fff-search-0.12.0/src/` (fetch by adding the dep); `references/fff` is a different commit — prose only.

## Hard rules (AGENTS.md + docs/project-structure.md §3)
- Scope: ONLY `crates/scode-index/**` plus your report. Never touch root `Cargo.toml`, other crates, `docs/`, `specs/`, `references/`, or git state other than the one commit named below.
- Dependencies: `scode-proto`, `fff-search`, `ignore`, `memchr`, `parking_lot` via `workspace = true` (fff is already `=0.12.0, default-features=false, features=["ripgrep"]` in root). Dev: `tempfile`, `proptest`, `divan`. Nothing else; a missing pin -> STOP and report with the crates.io citation.
- Crate-level attribute `forbid(unsafe_code)` and `deny(missing_docs)` in `src/lib.rs`; document every public item. Public APIs return `scode_proto::ScodeResult<T>`; NO panic on public input (no `unwrap`/`expect`/`assert` outside `#[cfg(test)]`).
- Dependency direction: `cargo tree -p scode-index -e normal --prefix none | awk '{print $1}' | sort -u` must contain none of: nsh, tokio, scode-doc, lsp-types, grep-searcher (fff's own `ripgrep` feature may pull `fff-grep`; that is transitive — say so), serde_json. Also paste `cargo tree -e features -i gix` (must print nothing) and confirm no `libgit2` package resolves.
- **Never** call `fff_search::log::init_tracing` or `install_panic_hook` (ADR-0010): add a grep rule unit test over `crates/scode-index/src` asserting neither identifier appears in non-comment code, plus a comment explaining why.
- Performance: every budget needs a Divan bench (`crates/scode-index/benches/index_bench.rs`, `harness = false`) with a generated fixture tree (100k files in nested dirs, built once per bench process under `$HOME/cache`), a measured number, and a written fallback. Never invent a number; label vendor numbers as vendor.
- Verification (all must pass before reporting):
  ```sh
  cargo fmt -p scode-index && cargo fmt -p scode-index -- --check
  cargo test -p scode-index
  cargo clippy -p scode-index --all-targets -- -D warnings
  cargo bench -p scode-index --no-run
  cargo doc -p scode-index --no-deps -D warnings
  ```

## Skills to read first (absolute paths; also installed under ~/.config/opencode/skills/)
- /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-succinct-structures/SKILL.md (path sets, bitsets vs HashSet, ranking structures)
- /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-parallel-cache/SKILL.md (walker parallelism, contention, eviction)
- /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-string-perf/SKILL.md (path interning; no String per entry)
- /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-superopt/SKILL.md
- /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-guardrails/SKILL.md

## Required reading
- `docs/adr/0010-file-index.md` (ONE fff crate; exact `FilePickerOptions`; never the hook installers; runtime self-test; 500k cap; IgnoreIndex fallback; benchmark before trusting vendor numbers).
- `docs/prd/090-workspace-io.md` §4 (file index and quick open) and §13; `docs/prd/100-performance.md` §2 ("Quick open first results <= 50 ms warm").
- `research/fff-integration.md`, `research/fff-analysis.md` (SIGSEGV handler / panic hook path, LMDB envs, notify fork, RSS numbers are vendor), `research/claims-audit.md` rows for fff.
- `docs/project-structure.md` §2–§3 (scode-index: proto + fff-search + ignore; forbidden: UI, LSP, text search).

## Contract
- `pub trait FileIndex: Send + Sync`: `wait_ready(&self, timeout: Duration) -> ScodeResult<IndexStats>`, `search_paths(&self, query: &str, limit: usize) -> ScodeResult<Vec<PathMatch>>`, `watch(&self) -> ScodeResult<WatchHandle>` (channel-backed; coalesced to a 75 ms batch of `IndexEvent { kind, path, old_path }`), `record_open(&self, path: &Path)`, `stats(&self) -> IndexStats`, `reset_persistent(&self) -> ScodeResult<()>`, `close(self) -> ScodeResult<()>`. Constructors: `FffIndex::open(root: &Path, storage: &StoragePaths) -> ScodeResult<Self>`, `IgnoreIndex::open(root: &Path) -> ScodeResult<Self>`, and `pub fn open_best(root, storage) -> ScodeResult<(Box<dyn FileIndex>, EngineId)>` that falls back to Ignore on any fff init error (returned as a warning, never a panic).
- `IndexStats { files, dirs, bytes, complete: bool, capped: bool, engine: EngineId, rss_bytes: Option<u64> }`; `EngineId { Fff, Ignore }`; `PathMatch { path: PathBuf, score: f32, frecency: u32, source: MatchSource }`.
- `FffIndex`: wrapper over `fff_search::FilePicker` with the EXACT options from ADR-0010 (`enable_mmap_cache=false`, `enable_content_indexing=false`, `cache_budget=ContentCacheBudget::zero()`, `mode=Neovim`, `follow_symlinks=false`, `watch=true` — verify the real field names in the 0.12.0 source and cite them); results capped at `limit`; **500k-entry cap enforced in the wrapper** (stop feeding above it, `capped=true`, raise scan throttle); persistence only under the storage root; LMDB only for frecency/query history (two envs, <= 24 MiB, destroy on decode failure).
- `IgnoreIndex`: fallback on the `ignore` walker (gitignore/global excludes honoured), parallel walk with a bounded result set, own ranking: a **subsequence scorer over `memchr`** (in-crate, MIT-licensed original; smart-case; word-boundary, path-separator and extension bonuses; a small in-memory frecency map). Same trait, same semantics (parity below).
- **Runtime self-test** `FffIndex::self_test_hooks_unchanged() -> ScodeResult<()>`: on Linux read `/proc/self/status` (`SigCgt:`, `SigIgn:`) before and after index init (SIGSEGV = bit 12) and assert unchanged; install a custom panic hook before init, trigger a controlled panic in a spawned thread afterwards and assert the custom hook ran (not fff's).
- Background build thread (incremental, cancellable, in memory); `wait_ready` with a short timeout returns partial stats with `complete=false`; first root entries available < 100 ms.
- No network; no disk outside the storage root; everything disposable.

## Budgets (ADR-0010 + 090 §13) — Divan `crates/scode-index/benches/index_bench.rs`
| bench | budget |
|---|---|
| `index_100k_warm` (second `open` on the same tree) | <= 2 s |
| `quick_open_100k_warm` p95 (100 queries x >= 30 samples: e.g. "main rs", "config", "mod", "lib") | <= 50 ms p95 |
| `quick_open_ignore_100k` (same queries, IgnoreIndex) | report; must be < 150 ms p95 to be a viable fallback |
| `rss_200k` (VmRSS delta after indexing a 200k-file tree; a bench that prints or an `#[ignore]` test) | <= 80 MB overhead |
Report engine, file count, and that fff's mmap/content caches stayed disabled.

## Correctness
- Parity (testing/parity-testing mindset): for 200 random queries on a 5k-file synthetic tree, every path returned by `IgnoreIndex` with score > 0 is also returned by `FffIndex` (order may differ) — report overlap; where fff's typo tolerance finds more, document it.
- Ranking determinism: same tree + same query -> identical order across two runs and two `open`s.
- Cap: a lowered-cap unit test (make the cap a `const` or configurable) -> `capped=true`, still answers, no unbounded memory.
- Watch: a tempdir integration test (create/rename/delete -> batch within a bounded wait; no sleep loops).
- Hooks-unchanged self-test passes; `reset_persistent` deletes the env dirs; a garbage LMDB dir -> destroyed and recreated with a warning (simulate by writing garbage into the env dir before `open`).
- If fff fails to BUILD or INIT on this box: ship trait + `IgnoreIndex` green, mark `FffIndex` `BLOCKED: <exact cargo error>` in the report; do NOT work around a native build failure.

## Deliver
1. Report `research/notes/W5-index.md` (<= 70 lines): files, public API summary, dependency-direction output (+ the gix/libgit2 check), test counts, bench table (name, fixture, median/p95, budget, verdict), RSS numbers, honest misses with the written fallback, open questions, reviewer focus.
2. Commit on your worktree branch (DO NOT push): `git add crates research/notes/W5-index.md && git commit -m "feat(scode-index): <summary>"`.
3. Notify: `hc send t5g 'w5-index: DONE <one-line summary with the key budget numbers>'` (or `w5-index: BLOCKED <reason>`).
Do NOT start subagents.
