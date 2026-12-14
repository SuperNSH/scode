# Brief W6-bench — `scode-bench`: budgeted scenarios for syntax / index / workspace / lsp

Worktree: `/home/thragg/nsh/scode-wt-w6-bench` (branch `opt/w6-bench`).
Scope: `crates/scode-bench/**` only (+ report `research/notes/W6-bench.md`). You may add `scode-syntax`, `scode-languages`, `scode-index`, `scode-workspace`, `scode-lsp` as `workspace = true` dependencies of `scode-bench`; nothing else changes outside the crate.

## Environment
- `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`; `export CARGO_TARGET_DIR=$HOME/cache/w6-bench-target`; `export TMPDIR=$HOME/cache/tmp` (never `/tmp`); fixture trees under `$HOME/cache/w6-bench-fixtures`.
- Do NOT touch root `Cargo.toml`, other crates, `docs/`, `specs/`, or git state other than the one commit below.

## Read first
- `crates/scode-bench/src/{scenarios,audit,stats,fixtures,main}.rs` (the existing harness: `ScenarioScale` with a `tiny()` for tests, `BenchRecord` schema 1, `AllocGuard`, `AuditRow` verdicts, `--scenario/--all/--audit/--json/--compare`, `ALL_SCENARIOS` order).
- `research/notes/W1-bench-harness.md` (how the doc scenarios were built; same method), `research/notes/{W5-syntax,W5-index,W5-workspace,W5-lsp}.md` (the budgets each crate claims and the benches they ship).
- `docs/prd/100-performance.md` §3–§5 (definitions, outliers never dropped, p95 gates, result schema).
- Skills: /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-superopt/SKILL.md, /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-guardrails/SKILL.md.

## Task: one scenario per PRD budget, measured with the harness method (warmup untimed, >= 30 timed samples, outliers kept, allocs/bytes per op), each with a `tiny()` scale so `cargo test` runs it fast
| scenario | metric | fixture | budget p95 (audit row) |
|---|---|---|---|
| `syntax_initial_highlight_1k` | `highlight_ms` | generated 1k-line Rust (reuse `fixtures::rust_lines`) | 30 ms (050 §8) |
| `syntax_reparse_1char_1k` | `reparse_ms` (per edit over >= 300 single-char edits at random positions, one sample per edit) | same | 8 ms |
| `syntax_register_pack` | `register_ms` | rust pack | 5 ms — will FAIL; the audit row must show FAIL honestly (W5-syntax documents the fallback) |
| `index_100k_warm` | `index_ms` (second `open`) | generated 100k-file tree | 2000 ms (090 §13) |
| `quick_open_100k` | `quick_open_ms` (per query, >= 30 queries: "main rs", "config", "mod", "lib", "readme") | same tree | 50 ms (100 §2) |
| `workspace_save_1mb` | `save_ms` | 1 MiB under `$HOME/cache` | 20 ms (090 §13) |
| `workspace_detect_encoding_1mb` | `detect_ms` | 1 MiB UTF-8 and 1 MiB UTF-16LE | 2 ms |
| `lsp_client_overhead` | `overhead_ms` per request (encode + decode against an in-process scripted peer; exclude server time — if `scode-lsp` exposes no in-process peer, drive the mock server from `crates/scode-lsp/tests/common` via `include!` and subtract the scripted delay) | mock completion reply | 5 ms (060 §9) |
| `lsp_diagnostics_5k` | `diagnostics_ms` | 5k JSON diagnostics -> typed | 20 ms |
Use each crate's public API only; do not re-implement crate internals in the harness. Where a crate already ships the Divan bench, the harness scenario is the end-to-end p50/p95/p99 record (the PRD wants both layers: 100 §4 items 1 and 4).
- Keep `--all` total runtime under ~3 min on this VM: the 100k tree is built once per process and cached under `$HOME/cache/w6-bench-fixtures` (reuse if present); mark it in the fixture name.
- `--audit` adds the rows above with the budgets; exit code 1 on any FAIL (as today). The expected result on this VM: everything PASS except `syntax_register_pack` (FAIL, known, documented).
- Tests: every new scenario runs at `tiny()` scale under `cargo test -p scode-bench`; audit verdict logic covers the new rows; `--self-test` still passes.

## Verify
```sh
cargo fmt -p scode-bench && cargo fmt -p scode-bench -- --check
cargo test -p scode-bench
cargo clippy -p scode-bench --all-targets -- -D warnings
cargo run --release -p scode-bench -- --self-test
cargo run --release -p scode-bench -- --all --audit --json target/bench-core-w6.json
```

## Deliver
1. `research/notes/W6-bench.md` (<= 50 lines): the audit table exactly as printed (p50/p95/p99, allocs/op, verdicts), runtime of `--all`, anything that could not be harnessed and why.
2. Commit on `opt/w6-bench` (DO NOT push): `git add crates/scode-bench research/notes/W6-bench.md && git commit -m "feat(bench): budgeted scenarios for syntax/index/workspace/lsp"`.
3. `hc send t5g 'w6-bench: DONE <one-line: scenarios added, PASS/FAIL counts, --all runtime>'` (or `w6-bench: BLOCKED <reason>`).
Do NOT start subagents.
