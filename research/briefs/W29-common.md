# W29 common rules — deep performance + UI-readiness pass (read this first, in full)

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-15 |
| Depends on | `research/notes/ROOT-CORE-SUMMARY.md` (§1–§12), `AGENTS.md`, `docs/project-structure.md` |

Every crate passed its correctness audit (W28: 660 tests, TLC 5/5). This wave asks two questions and
accepts only measured answers: **(1) is there remaining headroom on any PRD-budgeted path, and (2) is the
core bindable as-is through nshm?** Your area brief names your `ID` (`w29-<area>`) and your targets.

## Hard rules
- **READ-ONLY** on `crates/**`, `docs/**`, `specs/**`, `tasks/**`, `Cargo.toml`, `Cargo.lock`, `ext/**`.
  You write ONLY `research/notes/<ID>.md` and `research/probes/<ID>/**`, in the main checkout
  `/home/thragg/nsh/scode` (branch `feat/root-core`). Do **not** run `git add/commit/stash/checkout/branch`,
  do not create worktrees; the orchestrator commits everything. Nobody else edits the checkout.
- Scratch lives OUTSIDE the repo under `$HOME/cache/<ID>/` (probe crates, fixtures, build logs).
  **Never `/tmp`** (tmpfs, 92% full). Set `TMPDIR` in every shell.
- Every shell starts with:
  `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/perf-shared; export CARGO_BUILD_JOBS=4`
  Do not set `RUSTFLAGS` (it invalidates the shared cache) unless your brief says so — then use your own
  target dir `$HOME/cache/<ID>-target`. The box: 6 vCPUs (EPYC, AVX2/AVX-512), ~3 GB free RAM, two sibling
  agents. Never `-j` above 4, never two cargo builds at once, never `cargo clean`, never `rm -rf` anything
  under `$HOME/cache` that is not yours.
- `perf-shared` is pre-warmed with `cargo build --release --workspace --all-targets` and `cargo bench --no-run --workspace`.
  **Probe crates** are separate cargo projects: own `Cargo.toml` with an **empty `[workspace]` table**
  (otherwise cargo attaches them to the root workspace), path deps on `/home/thragg/nsh/scode/crates/<crate>`,
  and a copy of the root lockfile (`cp /home/thragg/nsh/scode/Cargo.lock .`) so versions match and artifacts
  are reused. Build and measure with `--release` only.
- No subagents. No `unsafe`. Stable `rustc 1.100.1` only — no `std::simd`, no nightly features (nightly is
  installed; you may use it for `cargo asm`-style inspection but a recommendation must work on stable).
- Rust skills: read the ones relevant to your area in full before measuring (`ls ~/.agents/skills`; they are
  at `references/hmziqrs-ai/languages/rust/*`): rust-fast-architecture, rust-fast-path-equivalence,
  rust-ownership-reuse, rust-shared-work, rust-parallel-cache, rust-string-perf, rust-simd-crates,
  rust-simd-kernels, rust-succinct-structures. Cite the technique you apply.
- Honesty rules (AGENTS.md): mark **verified** (path:line read; command run) vs **assumed**. Never invent a
  number. Every number carries units, method, and box state (`uptime` 1-min load before/after). A miss with a
  written fallback beats a claim.

## Measurement protocol (shared box → load-robust numbers)
- **Timing**: `--release`; ≥3 warm-up + ≥30 iterations; `std::hint::black_box` on inputs and outputs;
  report p50, min, p95. If 1-min load > 3 or a sibling `cargo`/`rustc` is running, say so and mark p95
  untrusted (still report p50 and min). Prefer **ratios**: run an in-process oracle in the same run
  (memcpy of the working set, `memchr` over it, or the dependency's own primitive) and report
  "x % of <oracle>" — ratios survive load.
- **Allocations**: counts + bytes via `crates/scode-bench/src/alloc_tracker.rs` (`CountingAllocator` as
  `#[global_allocator]`, `snapshot()`, `AllocDelta`) in your probe binary. Read its API first.
- **Wake-ups / I/O**: no `perf`, no `strace` on this box. Use `/proc/self/status`
  (`voluntary_ctxt_switches`), `/proc/self/io` (`read_bytes`), `getrusage` (`ru_maxrss`), `VmHWM`.
- **Every proposed optimization is measured before it is recommended**: a scratch copy of the hot function
  with the change, or a feature/dependency-flag change, built in your probe. Report before → after (p50, p95,
  allocs, bytes). If you cannot measure it, write "unmeasured" and why. Estimates are labeled as estimates.
- **"No room" claims need a floor**: the path is within X % of a named oracle, or the time is dominated by a
  dependency's documented cost (quote it with a path/URL). Otherwise the item stays open.
- Correctness is not negotiable: name the invariant each change touches and the test / differential fuzz /
  TLA+ spec that guards it (see `research/notes/ROOT-CORE-SUMMARY.md`). A 20 % gain that weakens an
  invariant is a NO.

## Report — `research/notes/<ID>.md` (≤ 90 lines, tables over prose)
Header table (Status / Owner / Last updated / Depends on). Then:
1. **Hot-path map**: `fn (file:line)` → p50 / p95 (ms), allocs, bytes, PRD budget (cite the chapter+line), verdict.
2. **Opportunities, ranked by measured gain**: id, change (file:line), measured before → after, budget target,
   invariant touched + guard, effort, recommendation **DO / DEFER / NO** with the reason.
3. **Floors reached** (with the measurement that proves it).
4. **For the owner** — exact proposed text (budget lines, PRD/ADR amendments), each one line of decision.
5. **Probes** — what you copied to `research/probes/<ID>/` (no `target/`, no fixtures > 1 MB; a README with the
   one command that re-runs each number in the report).
Finish with exactly: `hc send t5g '<ID>: DONE <n_do>/<n_defer>/<n_no> <one-line headline with the biggest measured gain>'`
then stop. If something blocks you (toolchain, nsh build), capture the exact error in the report and do the
fallback your brief names.
