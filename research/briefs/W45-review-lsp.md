# W45 — final re-audit of scode-lsp after W43 (`- `scode-lsp` only (W43 merge `a3fbb4a` closing W39-01..03: `research/notes/w45-review-lsp.md`, `research/notes/w43-fix-lsp.md`)`)

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/ROOT-CORE-SUMMARY.md` §12, the W29 audit and W30 fix note for each crate below (and their probes under `research/probes/w29-*/`), `AGENTS.md`, `docs/project-structure.md` |

Final re-check of scode-lsp: W33 → … → W38 → W43. (1) Confirm every W35 finding is closed in merge `9c702de` (re-run the W35 probes; VERIFIED only if the probe passes and the regression test is red on the merge's first parent). (2) Attack the W43 fixes (verbatim-hit-first canonicalization in ClientFileOps and DiagnosticsStore::generation, serial guards in w30_regressions) and sweep the whole crate one last time for any remaining verbatim-URI lookup. (3) Anything missed in this code across all six waves.

## Scope
<SCOPE>

## Method (in this order)
1. **Read the diff of each merge** (`git log --merges --first-parent c4a4533..HEAD -- crates/<crate>`; `git show <merge>^1..<merge>`), the W29 report it implements and the W30 note that claims the proof. List every behaviour change a fixer made beyond the report's row (API changes, dependency changes, removed checks, moved wake-ups, changed ordering).
2. **Re-prove red**: for every regression test the fixer added, check out the merge's first parent into a scratch worktree (`git worktree add $HOME/cache/w45-<ID>-base <sha>`; build with `CARGO_TARGET_DIR=$HOME/cache/w45-review-lsp-target (own dir; build only when >= 3 GiB are available)`, `--release` where the test needs it), copy the test file in, run it, and record the failing assertion. A test that passes on pre-fix code is a finding (MEDIUM: the proof is void).
3. **Attack the invariant**: for each change name the invariant it touches and try to break it — removed polls (lost wake-up? shutdown ordering? a notify that fires before the waiter sleeps?), `Arc<str>`/`Box<str>` swaps, range-bounded highlight (tokens spanning the range edges, multi-byte boundaries, empty range), lazy compile (warning surfacing, a broken folds query on a language opened late), blocking receives (drop while blocked, watcher restart), by-reference callbacks (retaining sinks), ordered sub-chunk pipeline (global order, cancel mid-chunk, backpressure), prescan skip (a diff just under vs just over the cap; CR-CR segmentation), SWAR UTF-16 conversion (unpaired surrogates, CR-LF, 4-byte chars at block edges), single compiled bundle (case resolution, regex flags). Write and run a probe where reading is not enough; probes go under `research/probes/w45-review-lsp/`.
4. **Re-run the guards** yourself: the crate suites (`--all-targets`, plus `--ignored` where present), the differential fuzz the note names (≥ 120 s each), `cargo test --workspace --no-fail-fast` once (expect 804 passed / 0 failed / 6 ignored at `a989331`), `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`; TLC only if a spec-relevant behaviour changed (`specs/tla/run.sh`, `TLA2TOOLS_JAR=specs/tla/tla2tools.jar`).
5. **Re-measure two headline numbers per crate** with the W29 probe (README command) on this tree and compare with the note; a gain that does not reproduce is a LOW (document), a regression vs the pre-fix number is a HIGH.
6. Remove the scratch worktrees (`git worktree remove --force …`) before finishing. Read-only on `crates/**`, `docs/**`, `specs/**`; you write only `research/notes/w45-review-lsp.md` and `research/probes/w45-review-lsp/**`. Never `/tmp` (`TMPDIR=$HOME/cache/tmp`). `CARGO_BUILD_JOBS=3`. No subagents.

## Verdict and report — `research/notes/w45-review-lsp.md` (≤ 80 lines)
Header table (Status / Owner / Last updated / Depends on). Verdict line: **PASS** or **CHANGES NEEDED** with counts
(critical / high / medium / low). Findings table: id, severity, crate, file:line, what, reproducer (command + observed
output), the invariant at stake, proposed fix. Then: red-proof results (one line per test), guard results, re-measured
numbers (with `uptime` load), and "For the owner". Severity: critical = data loss or security; high = wrong result or
lost event/wake-up a user would hit; medium = void proof, flaky test, budget regression; low = cosmetic/edge.
Finish with exactly `hc send t5g '<ID>: DONE <PASS|CHANGES NEEDED> <c/h/m/l>'` — then stop.

## Environment
`export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/w45-review-lsp-target (own dir; build only when >= 3 GiB are available); export CARGO_BUILD_JOBS=3`
in every shell; checkout `/home/thragg/nsh/scode` at `feat/root-core` HEAD (read-only except the paths above).
Rust skills: `~/.agents/skills/rust-fast-path-equivalence/SKILL.md` (what an equivalence proof must look like).
