# W64 — final confirmation audit of scode-app after W63

One read-only reviewer (ID `w64-review-app`), same rules as the W33–W60 audits.

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/w62-review-app.md` (+ `research/probes/w62-review-app/`), `research/notes/w63-fix-app.md`, `research/notes/w61-fix-app.md`, `research/notes/w57-fix-app.md`, `docs/adr/0013-shared-editor-document.md`, `specs/tla/SaveWatch.tla`, `~/.agents/skills/rust-fast-path-equivalence/SKILL.md` |

## Scope
1. **Closure.** Re-run every W62 probe against HEAD; a finding is VERIFIED only if the probe passes and its
   regression test is red on the merge's first parent (`ae4a22a^1`).
2. **Attack W63.** The per-component predicate over every differing component (outer + inner moves in either
   order, cross-batch, with per-file events); the per-document backup-hold memory (cleared exactly by reopen /
   reload / save / conflict resolution / source reappearance — never by time; a held doc's later genuine rename
   must still work); the evidence-gated single-file fallback (ambiguity → `RescanNeeded`, never a guess; the
   genuine overwrite case still retargets).
3. **Anything missed.** This is the final confirmation: state explicitly whether any critical / high / medium
   remains anywhere you examined; list lows without blocking.
4. **Guards** as in the method section (expect the HEAD total / 0 failed / 6 ignored), plus the operation-model
   fuzz incl. extended trials (≥ 120 s).

## Method, verdict, report
Red-proof on the merge's first parent via a scratch worktree (`git worktree add $HOME/cache/w64-review-app-base <sha>`,
removed before finishing). Read-only on `crates/**`, `docs/**`, `specs/**`; write only `research/notes/w64-review-app.md`
and `research/probes/w64-review-app/**`. `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export
TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/w64-review-app-target; export CARGO_BUILD_JOBS=3`; build
only when ≥ 3 GiB are available; never two cargo builds at once; never `/tmp`; no subagents. Whole-workspace guard
once: `cargo test --workspace --no-fail-fast`, clippy `-D warnings`, fmt. Report ≤ 80 lines: header table; verdict
line **PASS** or **CHANGES NEEDED (c/h/m/l)**; findings table (id, severity, file:line, what, reproducer + observed
output, invariant, proposed fix); closure results; guard results. Finish with exactly
`hc send t5g 'w64-review-app: DONE <PASS|CHANGES NEEDED> <c/h/m/l>'` — then stop.
