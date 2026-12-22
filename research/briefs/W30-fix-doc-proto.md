# W30 — fix brief `w30-fix-doc-proto`: implement the measured opportunities of ``research/notes/w29-perf-doc-proto.md` (+ `research/probes/w29-perf-doc-proto/`)` in ``crates/scode-doc/**`, `crates/scode-proto/**``

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | ``research/notes/w29-perf-doc-proto.md` (+ `research/probes/w29-perf-doc-proto/`)` and their probes under `research/probes/w29-*/`, `AGENTS.md`, `docs/project-structure.md`, `research/notes/ROOT-CORE-SUMMARY.md` |

## Context
W29 measured every hot path with probes (numbers in the reports; nothing there is an estimate unless labeled).
You implement exactly the rows listed below **with proof**, in an isolated worktree. This is still the
correctness-first project: a perf change that weakens an invariant is a revert, not a fix.

## Rows
| row | what (report file:line) | must keep |
|---|---|---|
| D-O1 | `observe_diff_apply` fallback: skip the `line_starts_for_rope` pre-scan when `old_len` or `new_len` > `diff_byte_cap` (keep the cache hit); tier-2 recomputes into scratch when the table is empty (`shadow.rs:1059`, `diff.rs:1033`; tier-3 never reads it, `diff.rs:1656`) | DocSync (mirror not ahead, revision monotonic), `verify_whole` tier semantics (`diff.rs:789`); `docsync_props` + the text-oracle differential fuzz (≥ 60 s); regression = bytes allocated per observe_scattered_10MB: before ≈ 1 060 164, after ≤ 20 000; harness `observe_typing_large` 10 MB row before/after |
| D-O2 | Presized collects: `String::with_capacity(len)` before chunk `push_str` in `text()` ×2 and `slice_byte_range` (`shadow.rs:609`, `:807`, `:280`) | byte-identical text; regression = bytes per `text()` on 10 MiB: before ≈ 16.25 MB, after ≤ 10.5 MB |
| D-O3 | `utf16_to_byte_in_str`: ASCII shortcut (`is_ascii` ⇒ identity) + 32-byte SWAR block consume instead of the per-char loop (`coords.rs:264`) | the UTF-16 edit contract (ADR-0002); the 12 722-case coords differential becomes a test; regression = µs for unicode-at-end 256 KiB: before ≈ 182, after ≤ 90 |
| D-anomaly | Tier-2 `fill_line_starts_*`/interning peek rule merges `\r\r` into one segment (`diff.rs:499`, `:697`) unlike the `coords.rs:352` scan — write the test that pins it; if reconstruction is byte-identical and the segment difference is harmless, document it in the test; if it can change a diff output, fix it | reconstruction correctness; `verify_whole`; the text-oracle fuzz |
| D1 (optional) | Drop the post-apply `rope_equals_str` re-verification (`shadow.rs:1089`) **only if** you can show by construction that tier `verify_whole` already implies it for the fallback path; otherwise keep it and say so | belt-and-suspenders check beyond `verify_whole` |
| NO (do not touch) | N1–N7 (measured no gain or a wash) | |

## Setup
- Worktree `/home/thragg/nsh/scode-wt-w30-fix-doc-proto` on branch `opt/w30-fix-doc-proto` off `feat/root-core` (already created, clean).
  Every shell: `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export CARGO_TARGET_DIR=$HOME/cache/w30-fix-doc-proto-target; export TMPDIR=$HOME/cache/tmp; export CARGO_BUILD_JOBS=5`.
  `--release` for every number. Never `/tmp`. No subagents. No `unsafe`. Stable toolchain.
- Scope: ``crates/scode-doc/**`, `crates/scode-proto/**`` plus `research/notes/w30-fix-doc-proto.md`. No `docs/`, `specs/`, root `Cargo.toml` pins (a new
  dependency needs the orchestrator: propose it in the report; prefer std and already-pinned deps).
- Rules that stay: `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, `ScodeResult<T>` on public fns, no
  panics on public input, no nsh/tree-sitter types in non-owner crates.
- Read first: `~/.agents/skills/rust-fast-path-equivalence/SKILL.md` and `rust-fast-architecture`, the
  report(s) above in full, and every test the report names as a guard.

## Method, per row
1. **Red first.** Write the regression test that encodes the measured gain: an allocation-count assertion
   (a `#[global_allocator]` counting allocator in the crate's test target, or `scode-bench`'s
   `alloc_tracker` pattern) and/or a timing assertion whose bound sits above the after-p95 with ≥ 3× margin
   and below the before-p50; for "no polling" rows, a voluntary-context-switch assertion over an idle window.
   Run it on the pre-fix code and quote the failing assertion in the report.
2. Implement what the report describes (its file:line), keeping the named invariant; the equivalence /
   differential suites the report names stay green — run them before and after.
3. **Measure**: run the report's probe against the worktree's crates (copy the probe, repoint its path deps
   to the worktree) before → after; then the harness rows covering the path
   (`cargo run --release -p scode-bench -- --scenario <name>`), ≥ 2 runs, p50 compared, `uptime` noted.
   If a gain does not reproduce, keep the change only if the regression test is still meaningfully better;
   otherwise revert it and say so.
4. **Re-verify**: `cargo test -p <crates> --all-targets` (plus `--ignored` where the crate has real-server
   tests), the differential fuzz the report names (≥ 60 s), `cargo clippy --workspace --all-targets --
   -D warnings`, `cargo fmt --all -- --check`, then `cargo test --workspace --no-fail-fast`
   (expect 660 passed / 0 failed / 5 ignored at this HEAD plus your new tests).
5. A row that breaks an invariant or cannot be made red-first is **not shipped**: revert it and record it
   under "Disagreements, with evidence".

## Report — `research/notes/w30-fix-doc-proto.md` (≤ 80 lines)
Header table; findings table (row → fix file:line → test file:line → red assertion quoted → before/after
numbers with load → guard suites run); harness before/after per row; fuzz numbers; workspace totals;
**For the owner** (exact amendment texts: budgets moved, PRD/ADR lines); Disagreements.
Commits on `opt/w30-fix-doc-proto`: `perf(<crate>): …` (code + tests), `docs(notes): w30-fix-doc-proto`. `git status` clean at the
end; do not merge, push, or touch other worktrees. Finish with exactly
`hc send t5g 'w30-fix-doc-proto: DONE <n_fixed>/<n_reverted> <headline: biggest reproduced gain>'` — then stop.
