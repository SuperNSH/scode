# W33 — independent audit of the W30 performance changes (`- `scode-syntax` + `scode-languages` (+ the app call sites in the same merge) (merge `b7747f8`, note `research/notes/w30-fix-syntax.md`, report `research/notes/w29-perf-syntax.md`)
- `scode-workspace` + `scode-index` (merge `c19c295`, note `research/notes/w30-fix-ws-index.md`, report `research/notes/w29-perf-ws-index.md`)
- `scode-search` (+ the app call site in the same merge) (merge `a64629d`, note `research/notes/w30-fix-search.md`, report `research/notes/w29-perf-search.md`)`)

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/ROOT-CORE-SUMMARY.md` §12, the W29 audit and W30 fix note for each crate below (and their probes under `research/probes/w29-*/`), `AGENTS.md`, `docs/project-structure.md` |

You are the independent reviewer for performance work that has already been merged. Fixers proved their
regression tests red on pre-fix code and ran the guard suites; your job is to not believe them.

## Scope
<SCOPE>

## Method (in this order)
1. **Read the diff of each merge** (`git log --merges --first-parent c4a4533..HEAD -- crates/<crate>`; `git show <merge>^1..<merge>`), the W29 report it implements and the W30 note that claims the proof. List every behaviour change a fixer made beyond the report's row (API changes, dependency changes, removed checks, moved wake-ups, changed ordering).
2. **Re-prove red**: for every regression test the fixer added, check out the merge's first parent into a scratch worktree (`git worktree add $HOME/cache/w33-w33-review-syntax-ws-search-base <sha>`; build with `CARGO_TARGET_DIR=$HOME/cache/merge-target`, `--release` where the test needs it), copy the test file in, run it, and record the failing assertion. A test that passes on pre-fix code is a finding (MEDIUM: the proof is void).
3. **Attack the invariant**: for each change name the invariant it touches and try to break it — removed polls (lost wake-up? shutdown ordering? a notify that fires before the waiter sleeps?), `Arc<str>`/`Box<str>` swaps, range-bounded highlight (tokens spanning the range edges, multi-byte boundaries, empty range), lazy compile (warning surfacing, a broken folds query on a language opened late), blocking receives (drop while blocked, watcher restart), by-reference callbacks (retaining sinks), ordered sub-chunk pipeline (global order, cancel mid-chunk, backpressure), prescan skip (a diff just under vs just over the cap; CR-CR segmentation), SWAR UTF-16 conversion (unpaired surrogates, CR-LF, 4-byte chars at block edges), single compiled bundle (case resolution, regex flags). Write and run a probe where reading is not enough; probes go under `research/probes/w33-review-syntax-ws-search/`.
4. **Re-run the guards** yourself: the crate suites (`--all-targets`, plus `--ignored` where present), the differential fuzz the note names (≥ 120 s each), `cargo test --workspace --no-fail-fast` once (expect 700 passed / 0 failed / 5 ignored at `207e885`), `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`; TLC only if a spec-relevant behaviour changed (`specs/tla/run.sh`, `TLA2TOOLS_JAR=specs/tla/tla2tools.jar`).
5. **Re-measure two headline numbers per crate** with the W29 probe (README command) on this tree and compare with the note; a gain that does not reproduce is a LOW (document), a regression vs the pre-fix number is a HIGH.
6. Remove the scratch worktrees (`git worktree remove --force …`) before finishing. Read-only on `crates/**`, `docs/**`, `specs/**`; you write only `research/notes/w33-review-syntax-ws-search.md` and `research/probes/w33-review-syntax-ws-search/**`. Never `/tmp` (`TMPDIR=$HOME/cache/tmp`). `CARGO_BUILD_JOBS=4`. No subagents.

## Verdict and report — `research/notes/w33-review-syntax-ws-search.md` (≤ 80 lines)
Header table (Status / Owner / Last updated / Depends on). Verdict line: **PASS** or **CHANGES NEEDED** with counts
(critical / high / medium / low). Findings table: id, severity, crate, file:line, what, reproducer (command + observed
output), the invariant at stake, proposed fix. Then: red-proof results (one line per test), guard results, re-measured
numbers (with `uptime` load), and "For the owner". Severity: critical = data loss or security; high = wrong result or
lost event/wake-up a user would hit; medium = void proof, flaky test, budget regression; low = cosmetic/edge.
Finish with exactly `hc send t5g 'w33-review-syntax-ws-search: DONE <PASS|CHANGES NEEDED> <c/h/m/l>'` — then stop.

## Environment
`export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/merge-target; export CARGO_BUILD_JOBS=4`
in every shell; checkout `/home/thragg/nsh/scode` at `feat/root-core` HEAD (read-only except the paths above).
Rust skills: `~/.agents/skills/rust-fast-path-equivalence/SKILL.md` (what an equivalence proof must look like).
