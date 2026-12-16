# W33 — independent audit of the W30 performance changes (`- `scode-lsp` (merge `6e3c1bc`, note `research/notes/w30-fix-lsp.md`, report `research/notes/w29-perf-lsp.md`) and the allocator fix `207e885`
- `scode-doc` + `scode-proto` (merge `90a24a0`, note `research/notes/w30-fix-doc-proto.md`, report `research/notes/w29-perf-doc-proto.md`)`)

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/ROOT-CORE-SUMMARY.md` §12, the W29 audit and W30 fix note for each crate below (and their probes under `research/probes/w29-*/`), `AGENTS.md`, `docs/project-structure.md` |

You are the independent reviewer for W47 (`research/notes/w47-lazy-coords.md`, merge `1de2068`): `DocCoords` became lazy
and edit-local and `DocumentSync::did_change` stopped scanning the rope. This sits under the UTF-16 edit contract
(ADR-0002) and the LspSync text invariant, so attack the cache: stale per-line entries after edits that change the
line count (newline insert/delete at line start/end, CRLF split across an edit, CR-only, `\r\n` normalisation), edits at
multi-byte char boundaries, concurrent `did_change` vs server→doc conversions on other threads, cache growth over long
sessions (bound it or document it), revision gaps, undo/redo batches, and the flush/full-send path. Re-prove the fixer's
red tests on `1de2068^1`, re-run the 12 722-case corpus + the proptest + the LSP text-oracle and W10 fuzz yourself.

## Scope
- `scode-doc/src/coords.rs` and `crates/scode-lsp/src/sync.rs` as changed by `1de2068` (W47), with the eager implementation at `1de2068^1` as the oracle

## Method (in this order)
1. **Read the diff of each merge** (`git show 1de2068^1..1de2068`; `git show <merge>^1..<merge>`), the W29 report it implements and the W30 note that claims the proof. List every behaviour change a fixer made beyond the report's row (API changes, dependency changes, removed checks, moved wake-ups, changed ordering).
2. **Re-prove red**: for every regression test the fixer added, check out the merge's first parent into a scratch worktree (`git worktree add $HOME/cache/w33-w33-review-lsp-doc-base <sha>`; build with `CARGO_TARGET_DIR=$HOME/cache/w49-review-coords-target (own dir; build only when >= 3 GiB are available)`, `--release` where the test needs it), copy the test file in, run it, and record the failing assertion. A test that passes on pre-fix code is a finding (MEDIUM: the proof is void).
3. **Attack the invariant**: for each change name the invariant it touches and try to break it — removed polls (lost wake-up? shutdown ordering? a notify that fires before the waiter sleeps?), `Arc<str>`/`Box<str>` swaps, range-bounded highlight (tokens spanning the range edges, multi-byte boundaries, empty range), lazy compile (warning surfacing, a broken folds query on a language opened late), blocking receives (drop while blocked, watcher restart), by-reference callbacks (retaining sinks), ordered sub-chunk pipeline (global order, cancel mid-chunk, backpressure), prescan skip (a diff just under vs just over the cap; CR-CR segmentation), SWAR UTF-16 conversion (unpaired surrogates, CR-LF, 4-byte chars at block edges), single compiled bundle (case resolution, regex flags). Write and run a probe where reading is not enough; probes go under `research/probes/w33-review-lsp-doc/`.
4. **Re-run the guards** yourself: the crate suites (`--all-targets`, plus `--ignored` where present), the differential fuzz the note names (≥ 120 s each), `cargo test --workspace --no-fail-fast` once (expect 836 passed / 0 failed / 6 ignored at `1de2068`), `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check`; TLC only if a spec-relevant behaviour changed (`specs/tla/run.sh`, `TLA2TOOLS_JAR=specs/tla/tla2tools.jar`).
5. **Re-measure two headline numbers per crate** with the W29 probe (README command) on this tree and compare with the note; a gain that does not reproduce is a LOW (document), a regression vs the pre-fix number is a HIGH.
6. Remove the scratch worktrees (`git worktree remove --force …`) before finishing. Read-only on `crates/**`, `docs/**`, `specs/**`; you write only `research/notes/w33-review-lsp-doc.md` and `research/probes/w33-review-lsp-doc/**`. Never `/tmp` (`TMPDIR=$HOME/cache/tmp`). `CARGO_BUILD_JOBS=3`. No subagents.

## Verdict and report — `research/notes/w33-review-lsp-doc.md` (≤ 80 lines)
Header table (Status / Owner / Last updated / Depends on). Verdict line: **PASS** or **CHANGES NEEDED** with counts
(critical / high / medium / low). Findings table: id, severity, crate, file:line, what, reproducer (command + observed
output), the invariant at stake, proposed fix. Then: red-proof results (one line per test), guard results, re-measured
numbers (with `uptime` load), and "For the owner". Severity: critical = data loss or security; high = wrong result or
lost event/wake-up a user would hit; medium = void proof, flaky test, budget regression; low = cosmetic/edge.
Finish with exactly `hc send t5g 'w33-review-lsp-doc: DONE <PASS|CHANGES NEEDED> <c/h/m/l>'` — then stop.

## Environment
`export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/w49-review-coords-target (own dir; build only when >= 3 GiB are available); export CARGO_BUILD_JOBS=3`
in every shell; checkout `/home/thragg/nsh/scode` at `feat/root-core` HEAD (read-only except the paths above).
Rust skills: `~/.agents/skills/rust-fast-path-equivalence/SKILL.md` (what an equivalence proof must look like).
