# scode — handoff state (2026-12-27)

| | |
|---|---|
| Status | **complete** — the audit v3 follow-up pass is closed and gated; PR #2 awaits a merge by someone with write access to `SuperNSH/scode` |
| Owner | repo owner hmziq |
| Last updated | 2026-12-27 |
| Depends on | `research/notes/ROOT-CORE-SUMMARY.md` §14–§16, `research/notes/CORE-PROGRESS.md`, `research/notes/audit-v3-fix-*.md` (worker notes) |

## 1. Where everything lives

| What | Where | State |
|---|---|---|
| Repository | `/home/thragg/nsh/scode` (local `master`) | one worktree, no side branches |
| Upstream | `origin` = `git@github.com:SuperNSH/scode.git` | `master` = `f1bd1d0`; not writable from this box |
| Fork | `fork` = `https://github.com/hmziqagent/scode.git` | `audit-v3-fixes` = local `master` |
| PR | https://github.com/SuperNSH/scode/pull/2 | base `SuperNSH:master`, head `hmziqagent:audit-v3-fixes` |

Machine: `usr1`, 6 vCPU, 11 GiB RAM, **no swap**. `~/.cargo/config.toml` sets a shared `build.target-dir` (set `CARGO_TARGET_DIR` explicitly) and
`rustc-wrapper = kache` (**disable it for gates**: `RUSTC_WRAPPER=/usr/bin/env`).

## 2. Project state in one page

scode = a desktop IDE core on Native Shell (NSH). **UI (TSX, `src/`, `App.tsx`, `nsh.json`, `ext/scode-native/`) is not in this pass's scope** — the
pure-Rust core is. Approved per `docs/START-HERE.md` (`Approved: yes`).

| Layer | Members | Role |
|---|---|---|
| Root Cargo workspace (`/home/thragg/nsh/scode/Cargo.toml`, 13 crates) | `scode-proto` (errors/protocol types) · `scode-doc` (shadow of the editor buffer, coords, diff) · `scode-syntax` + `scode-languages` (tree-sitter) · `scode-workspace` (fs, save/verify, encoding, watch, backups, settings) · `scode-index` (file index) · `scode-lsp` (in-house LSP client) · `scode-search` (text/structural/AST) · `scode-app` (the app core: project, documents, poll, features, search, intel) · `scode-service` (`scode-ipc/v1`: frame/wire/channel, child loops `run`/`run_concurrent`, Supervisor, Linux sandbox Landlock+seccomp, `systemd-run --user --scope` memory limit) · `scode-vim` (opt-in Vim keymap core, default off) · `scode-ext` (extension capability algebra, receipts, scope matcher, wasmtime host behind `wasm`) · `scode-bench` (divan benches) | pure cores, no UI, `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` everywhere (exceptions: vendored `memtag`, `reader-core`) |
| Services (6 separate Cargo workspaces under `services/`) | `scode-git` (unsandboxed by design: execs `git`; **trust hard gate**) · `scode-acp` (Agent Client Protocol lane; unsandboxed, execs agent CLIs) · `scode-pdf` (vendored darkline/hayro reader-core + reader-export + memtag) · `scode-img` (>24 MP tiled renderer, memtag) · `scode-archive` (ZIP) · `scode-ext-host` (lazy WASM host, FD-only sandbox) | each spawned by `scode-service::Supervisor` over a socketpair; `scode-ipc/v1` frames |
| Specs | `specs/tla/*.tla`: DocSync, SaveWatch, LspSync, ExtRpc, SearchCancel, ServiceLifecycle, AcpApproval, AcpCatalog | TLC model checks; `MUTATION.md` |
| Docs | `docs/` (PRD chapters, ADRs, `ARCHITECTURE-EXTENSIONS.md`), `research/notes/` (the running log — **this is where state lives**), `tasks/M1.md` | docs/ synced to the code (`faeeabd`) |

**Last fully green gate** = `d8835c8`; numbers in `ROOT-CORE-SUMMARY.md` §16.5.

Gate forms (use exactly these; they are the `core-*.md` recorded forms):
- root: `cargo fmt --all -- --check` · `cargo clippy --workspace --all-targets -- -D warnings` · `cargo clippy -p scode-ext --features wasm --all-targets -- -D warnings` · `cargo test --workspace --no-fail-fast` · `cargo test -p scode-ext --features wasm` · `cargo test -p scode-vim --test vim_properties`
- git, acp, archive, ext-host: `cargo fmt --all -- --check` · `cargo clippy --all-targets -- -D warnings` · `cargo test --no-fail-fast` (from inside the service dir)
- img: **`cargo fmt -p scode-img -- --check`** (never bare `cargo fmt`: `vendor/memtag.rs` must stay verbatim) · `cargo clippy -p scode-img --all-targets -- -D warnings` · `cargo test -p scode-img --no-fail-fast` — **run alone**, its 5 s idle-switch test is load-sensitive
- pdf: **first-party only**: `rustfmt --edition 2024 --check src/lib.rs src/main.rs tests/*.rs tests/common/mod.rs benches/pdf_bench.rs` · `cargo clippy --workspace --no-deps --exclude reader-core --exclude reader-export --all-targets -- -D warnings` · `cargo test --workspace --no-fail-fast` (vendored `reader-core`/`reader-export` are not fmt-clean at `master`, one pre-existing upstream clippy warning in `hayro/raster.rs`)
- specs: `cd specs/tla && ./run.sh` (`export JAVA_TOOL_OPTIONS=-Xmx1g`; exit 0 = 8/8)

## 3. Done

Audit v3 fix pass: `ROOT-CORE-SUMMARY.md` §16.1–§16.4. Follow-up pass: §16.5.

Protocol changes a host/UI author must know are in the worker notes' "Protocol" sections and `docs/ARCHITECTURE-EXTENSIONS.md`.

## 4. Deferred / owner items that remain by design

- NSH 0.11.0 **UI wiring wave** (not started, out of scope for the core pass): `scode-app` must follow ACP turns via `events` and cancel with `bump_gen` /
  `cancel_scope`; git panel must show the trust prompt and re-send `open { trusted: true }`; hosts spawning pdf/img must pass
  `SandboxPolicy::with_font_dirs(default_font_dirs())` (default policy is now empty); `VimAction::Save` is a struct variant; `workspaceId` on
  install/call/event/document for `workspace:`-scoped extensions; hosts must understand `pgid` notices (the reference `Supervisor` does).
- **Gate #9**: the NSH fork rebase conflict in `crates/nsh-base/tests/base/editor.rs` (owner; see `ROOT-CORE-SUMMARY.md` §15.5).
- Licence allowlist / `deny.toml` (F-6), per-kind cancel UI, events not scoped by `roots:` (a redaction decision), `BlockHashIndex` + probe retirement,
  `delta_history_cap` setting, `verify_disk` mtime+len fast path — all listed in the worker notes' Follow-ups and `CORE-DECISIONS-APPLIED.md`.

## 5. Left

Merge PR #2. Nothing else is open from this pass.

## 6. Rules that keep this box safe (learned in this pass)

- 6 vCPU / 11 GiB / no swap: ≤ 2 concurrent cargo runs (`flock -o` slots), `CARGO_BUILD_JOBS=2` for subagents (3 for the orchestrator gate), `free -g` available ≥ 3 before each build, per-agent `CARGO_TARGET_DIR` under `~/cache/`, delete it after merge.
- Subagents: interactive `pi` via `hc run --bg --cwd <worktree>` with a scoped brief (owned files, red-first, report via `hc send t1fs`), `--thinking medium` for protocol/sandbox/TLA work; never `-p`; never nested subagents; `git stash` forbidden; fixtures killed on every path.
- Process-wide counters (`/proc/self/statm` RSS, `rchar`) are not per-test measurements: use structural sizes or single-process probes.
- After every `scode-ipc/v1` change, re-grep `services/*/tests` for raw-frame readers (`read_exact(&mut prefix)`, `Reply::from_header`) — `Channel::recv_reply()` skips all notices; `scode-img/tests/lifecycle.rs` skips `started` by hand.
- Merge only after the branch's own gate **and** re-run the combined gate: F2 and F3 were green alone and red together (`ROOT-CORE-SUMMARY.md` §16.5).

## 7. File index

Worker notes: `research/notes/audit-v3-fix-*.md`, `core-audit-v3-BLOCKER.md` (resolved). Summaries: `ROOT-CORE-SUMMARY.md` §15–§16, `CORE-PROGRESS.md`, `CORE-DECISIONS-APPLIED.md`, `OWNER-DECISIONS.md`. Directives and gate logs: `~/cache/audit-*.md`, `~/cache/audit-v3-*.log`.
