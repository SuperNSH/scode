# W62 — final confirmation audit of scode-app after W61

One read-only reviewer (ID `w62-review-app`), same rules as the W33–W60 audits.

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/w60-review-app.md` (+ `research/probes/w60-review-app/`), `research/notes/w61-fix-app.md`, `research/notes/w59-fix-app.md`, `research/notes/w57-fix-app.md`, `docs/adr/0013-shared-editor-document.md`, `specs/tla/SaveWatch.tla`, `~/.agents/skills/rust-fast-path-equivalence/SKILL.md` |

## Scope
1. **Closure.** Re-run every W60 probe against HEAD; a finding is VERIFIED only if the probe passes and its
   regression test is red on the merge's first parent (`git log -1 --merges`).
2. **Attack W61.** The per-component backup predicate (directory → `d~`, nested components, a backup-shaped
   component that is *not* the renamed one, per-file events after the directory event, cross-batch); the
   same-batch single-file retarget (rename + atomic replace, rename chains A→B→C, rename + delete of the new
   name, old-name recreation, `RescanNeeded` instead of silence).
3. **Anything missed.** This is the final confirmation: state explicitly whether any critical / high / medium
   remains anywhere you examined; list lows without blocking.
4. **Guards** as in the method section (expect the HEAD total / 0 failed / 6 ignored), plus the operation-model
   fuzz incl. extended trials (≥ 120 s).

## Method, verdict, report
Red-proof on the merge's first parent via a scratch worktree (`git worktree add $HOME/cache/w62-review-app-base <sha>`,
removed before finishing). Read-only on `crates/**`, `docs/**`, `specs/**`; write only `research/notes/w62-review-app.md`
and `research/probes/w62-review-app/**`. `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export
TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/w62-review-app-target; export CARGO_BUILD_JOBS=3`; build
only when ≥ 3 GiB are available; never two cargo builds at once; never `/tmp`; no subagents. Whole-workspace guard
once: `cargo test --workspace --no-fail-fast`, clippy `-D warnings`, fmt. Report ≤ 80 lines: header table; verdict
line **PASS** or **CHANGES NEEDED (c/h/m/l)**; findings table (id, severity, file:line, what, reproducer + observed
output, invariant, proposed fix); closure results; guard results. Finish with exactly
`hc send t5g 'w62-review-app: DONE <PASS|CHANGES NEEDED> <c/h/m/l>'` — then stop.
