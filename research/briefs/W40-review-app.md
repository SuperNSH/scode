# W33 — independent audit of the W30 performance changes (`- `scode-lsp` (merge `6e3c1bc`, note `research/notes/w30-fix-lsp.md`, report `research/notes/w29-perf-lsp.md`) and the allocator fix `207e885`
- `scode-doc` + `scode-proto` (merge `90a24a0`, note `research/notes/w30-fix-doc-proto.md`, report `research/notes/w29-perf-doc-proto.md`)`)

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/ROOT-CORE-SUMMARY.md` §12, the W29 audit and W30 fix note for each crate below (and their probes under `research/probes/w29-*/`), `AGENTS.md`, `docs/project-structure.md` |

You are the independent reviewer for everything that landed in `scode-app` (and the scode-index watcher bridge)
since W28: perf rows (W31, W31b) and twenty new feature APIs (W32a, W32b). Fixers proved their tests red on
pre-fix code and ran the guard suites; your job is to not believe them. For feature APIs, attack the error arms
and the lifecycle interactions (session restore, trust revoke/re-trust, close_project with pending streamed
search, settings live-apply during in-flight requests, read-only outside-root docs under revoke).

## Scope
- `scode-app` merges: W31 `f836e4a` (`research/notes/w31-fix-app.md`), W31b `5cc6126` (`research/notes/w31b-fix-misc.md`, incl. the scode-owned fff watcher bridge in `scode-index`), W32a `4c3c80e` (`research/notes/w32-gaps-files.md`), W32b `fdb0488` (`research/notes/w32-gaps-intel.md`)
- The app-side call sites changed by W30 merges (highlight range request, search callbacks)
- Also read `research/notes/w29-uiready.md` §3–§5 (event/lifecycle/error contract) and check the new APIs keep it

## Method (in this order)
1. **Read the diff of each merge** (`git log --merges --first-parent c90fa1e..HEAD -- crates/scode-app crates/scode-index`; `git show <merge>^1..<merge>`), the W29 report it implements and the W30 note that claims the proof. List every behaviour change a fixer made beyond the report's row (API changes, dependency changes, removed checks, moved wake-ups, changed ordering).
2. **Re-prove red**: for every regression test the fixer added, check out the merge's first parent into a scratch worktree (`git worktree add $HOME/cache/w33-w33-review-lsp-doc-base <sha>`; build with `CARGO_TARGET_DIR=$HOME/cache/merge-target`, `--release` where the test needs it), copy the test file in, run it, and record the failing assertion. A test that passes on pre-fix code is a finding (MEDIUM: the proof is void).
3. **Attack the invariant**: for each change name the invariant it touches and try to break it — removed polls (lost wake-up? shutdown ordering? a notify that fires before the waiter sleeps?), `Arc<str>`/`Box<str>` swaps, range-bounded highlight (tokens spanning the range edges, multi-byte boundaries, empty range), lazy compile (warning surfacing, a broken folds query on a language opened late), blocking receives (drop while blocked, watcher restart), by-reference callbacks (retaining sinks), ordered sub-chunk pipeline (global order, cancel mid-chunk, backpressure), prescan skip (a diff just under vs just over the cap; CR-CR segmentation), SWAR UTF-16 conversion (unpaired surrogates, CR-LF, 4-byte chars at block edges), single compiled bundle (case resolution, regex flags). Write and run a probe where reading is not enough; probes go under `research/probes/w33-review-lsp-doc/`.
4. **Re-run the guards** yourself: the crate suites (`--all-targets`, plus `--ignored` where present), the differential fuzz the note names (≥ 120 s each), `cargo test --workspace --no-fail-fast` once (expect 777 passed / 0 failed / 6 ignored at `fdb0488`), `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`; TLC only if a spec-relevant behaviour changed (`specs/tla/run.sh`, `TLA2TOOLS_JAR=specs/tla/tla2tools.jar`).
5. **Re-measure two headline numbers per crate** with the W29 probe (README command) on this tree and compare with the note; a gain that does not reproduce is a LOW (document), a regression vs the pre-fix number is a HIGH.
6. Remove the scratch worktrees (`git worktree remove --force …`) before finishing. Read-only on `crates/**`, `docs/**`, `specs/**`; you write only `research/notes/w33-review-lsp-doc.md` and `research/probes/w33-review-lsp-doc/**`. Never `/tmp` (`TMPDIR=$HOME/cache/tmp`). `CARGO_BUILD_JOBS=4`. No subagents.

## Verdict and report — `research/notes/w33-review-lsp-doc.md` (≤ 80 lines)
Header table (Status / Owner / Last updated / Depends on). Verdict line: **PASS** or **CHANGES NEEDED** with counts
(critical / high / medium / low). Findings table: id, severity, crate, file:line, what, reproducer (command + observed
output), the invariant at stake, proposed fix. Then: red-proof results (one line per test), guard results, re-measured
numbers (with `uptime` load), and "For the owner". Severity: critical = data loss or security; high = wrong result or
lost event/wake-up a user would hit; medium = void proof, flaky test, budget regression; low = cosmetic/edge.
Finish with exactly `hc send t5g 'w33-review-lsp-doc: DONE <PASS|CHANGES NEEDED> <c/h/m/l>'` — then stop.

## Environment
`export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/merge-target; export CARGO_BUILD_JOBS=4`
in every shell; checkout `/home/thragg/nsh/scode` at `feat/root-core` HEAD (read-only except the paths above).
Rust skills: `~/.agents/skills/rust-fast-path-equivalence/SKILL.md` (what an equivalence proof must look like).
