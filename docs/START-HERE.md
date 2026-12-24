# Start here — scode

| | |
|---|---|
| Status | Core W1–W87 complete; **W89+ approved** per [ARCHITECTURE-EXTENSIONS.md](ARCHITECTURE-EXTENSIONS.md) |
| Approved | **yes** |
| Owner | hmziq |
| Last updated | 2026-12-14 |

**If `Approved: no`, do not write implementation code.** Read the PRD, fix docs with an ADR, or run
research/spikes only. **If `Approved: yes`, start at `tasks/M1.md` task M1-01 and work in order.**

## Read order (one pass, ~45 minutes)

1. `docs/README.md` — master PRD, scope, budgets, decisions.
2. `docs/prd/010-product-scope.md` — what is P0 and what “done” means.
3. `docs/prd/030-architecture.md` — threads, crates, invariants.
4. `docs/prd/040-editor-substrate.md` — what NSH owns and the two known gaps.
5. `docs/project-structure.md` — target tree and dependency rules.
6. `docs/prd/080-ui-nsh.md` — app structure, backend choice, spikes.
7. `docs/prd/100-performance.md` — budgets, harness, gates.
8. `docs/prd/130-roadmap.md` — milestones, M1 exit, staffing.
9. The ADRs relevant to your task (`docs/adr/`).

## Non-negotiable rules

- The Editor owns the buffer and undo. `scode-doc` mirrors it. Never build a second text engine.
- Cores are pure Rust crates: no `nsh` types, no UI, no disk except `scode-workspace`.
- Only `ext/scode-native` touches `nsh-core`/`nsh-base`.
- Every async result carries `(doc, rev)` or an Editor request id; stale results are dropped.
- No feature without a line in 010; no performance claim without a method and a benchmark.
- Do not fork NSH or add a second rope/diff/parser/fuzzy engine without a new ADR.
- Report with evidence: files changed, tests run, numbers, blockers.

## Environment (usr1)

- `nsh 0.9.0` at `~/.nsh/bin/nsh`; Rust at `~/.cargo/bin`; Bun at `~/.bun/bin`.
- References are shallow clones under `references/` on usr1 (gitignored); inventory in
  `research/reference-inventory.md`. A fresh clone does not have them; clone the ones you need.
- usr1 is headless: Linux UI tests use `xvfb-run -a`; macOS/IME numbers require a Mac.
- Never use `/tmp` for builds on usr1 (small tmpfs); use the repo `target/` and `$HOME/cache`.

## M1 in one line

Scaffold the mixed NSH app + Cargo workspace, land the upstream Editor delta/echo patch, build the
`scode-doc` mirror with DocSync, wire the Editor slice (open/type/undo/find/save/reload), one Rust
language pack, LSP diagnostics, the shell and quick open, and a real perf harness. Details and
acceptance tests: `tasks/M1.md`.

## Commands you will need

```sh
nsh run --target linux          # or macos
nsh check
nsh test                        # headless UI
cargo test -p scode-doc
cargo bench -p scode-doc
xvfb-run -a nsh test --target linux
./tools/tla/run.sh
```

## When stuck

- Missing decision → write a short ADR, ask the owner, do not guess silently.
- Missing pin/version → check `research/dependency-pin-check.md` and crates.io; do not “fix” it from
  a Git checkout.
- Performance question → measure the smallest fixture first; record the command.
- NSH bug → file an upstream issue with a repro and link it in the task report.