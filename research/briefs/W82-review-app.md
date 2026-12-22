# W82 — final confirmation audit of scode-app after W81

One read-only reviewer (ID `w82-review-app`), same rules as the W33–W60 audits.

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/w80-review-app.md` (+ `research/probes/w80-review-app/`), `research/notes/w81-fix.md`, `research/notes/w79b-fix.md` (+ `research/probes/w79b-fix/`), `research/notes/w57-fix-app.md`, `docs/adr/0013-shared-editor-document.md`, `specs/tla/SaveWatch.tla`, `~/.agents/skills/rust-fast-path-equivalence/SKILL.md` |

## Scope
1. **Closure.** Re-run every W72 probe against HEAD; a finding is VERIFIED only if the probe passes and its
   regression test is red on the merge's first parent (`HEAD^1`).
2. **Attack W79b/W81.** The carry-admission rule (vacated path or closed chain; every blocked-carry
   composition, chains meeting swaps, a closed chain with one link blocked, chunked batches), the deterministic
   property test (run it 5 times), `release_collisions` (second arrival on a released origin, loser with a free
   origin vs none), `rename_file` with deleted siblings and with a document opened at the target during
   `willRenameFiles` (and during the move itself), then the whole W71–W81 surface once more end to end
   (vim/emacs/VS Code/JetBrains saves, clean and dirty, real watcher).
3. **Anything missed.** State explicitly whether any critical / high / medium / low remains anywhere you
   examined; the owner wants mediums and lows closed too, so list every low precisely with a probe.
4. **Guards** as in the method section (expect the HEAD total / 0 failed / 6 ignored), plus the operation-model
   fuzz incl. extended trials (≥ 120 s).

## Method, verdict, report
Red-proof on the merge's first parent via a scratch worktree (`git worktree add $HOME/cache/w82-review-app-base <sha>`,
removed before finishing). Read-only on `crates/**`, `docs/**`, `specs/**`; write only `research/notes/w82-review-app.md`
and `research/probes/w82-review-app/**`. `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export
TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/w82-review-app-target; export CARGO_BUILD_JOBS=3`; build
only when ≥ 3 GiB are available; never two cargo builds at once; never `/tmp`; no subagents. Whole-workspace guard
once: `cargo test --workspace --no-fail-fast`, clippy `-D warnings`, fmt. Report ≤ 80 lines: header table; verdict
line **PASS** or **CHANGES NEEDED (c/h/m/l)**; findings table (id, severity, file:line, what, reproducer + observed
output, invariant, proposed fix); closure results; guard results. Finish with exactly
`hc send t5g 'w82-review-app: DONE <PASS|CHANGES NEEDED> <c/h/m/l>'` — then stop.
