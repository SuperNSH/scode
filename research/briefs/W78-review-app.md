# W78 — confirmation audit of scode-app after W77

One read-only reviewer (ID `w78-review-app`), same rules as the W33–W60 audits.

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/w76-review-app.md` (+ `research/probes/w76-review-app/`), `research/notes/w77-fix.md` (+ `research/probes/w77-fix/`), `research/notes/w75-fix.md`, `research/notes/w57-fix-app.md`, `docs/adr/0013-shared-editor-document.md`, `specs/tla/SaveWatch.tla`, `~/.agents/skills/rust-fast-path-equivalence/SKILL.md` |

## Scope
1. **Closure.** Re-run every W72 probe against HEAD; a finding is VERIFIED only if the probe passes and its
   regression test is red on the merge's first parent (`HEAD^1`).
2. **Attack W77.** New surface: the under-lock drain before the clean/dirty branch (can it run user-visible
   call sites, double-apply an edit, or race the shared editor's own drain?), the restored `FileChanged` for
   document-less renames (every path, every event kind, exactly once), atomic batch planning (`reconcile_moves`,
   `surface_missing`, `close`, `follow_move`, trust changes landing between chunks of a >256-event batch),
   the deduped scan, the JetBrains/Emacs shape holds (false positives on real user names), idempotent
   `deleted_on_disk` (KeepMine survives folder rename, duplicate `Removed`, `RescanNeeded`; and the opposite: a
   genuine second deletion after the file came back must raise again), plus the whole W71–W75 surface once
   more end to end (vim/emacs/VS Code/JetBrains saves, clean and dirty, real watcher).
3. **Anything missed.** State explicitly whether any critical / high / medium / low remains anywhere you
   examined; the owner wants mediums and lows closed too, so list every low precisely with a probe.
4. **Guards** as in the method section (expect the HEAD total / 0 failed / 6 ignored), plus the operation-model
   fuzz incl. extended trials (≥ 120 s).

## Method, verdict, report
Red-proof on the merge's first parent via a scratch worktree (`git worktree add $HOME/cache/w78-review-app-base <sha>`,
removed before finishing). Read-only on `crates/**`, `docs/**`, `specs/**`; write only `research/notes/w78-review-app.md`
and `research/probes/w78-review-app/**`. `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export
TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/w78-review-app-target; export CARGO_BUILD_JOBS=3`; build
only when ≥ 3 GiB are available; never two cargo builds at once; never `/tmp`; no subagents. Whole-workspace guard
once: `cargo test --workspace --no-fail-fast`, clippy `-D warnings`, fmt. Report ≤ 80 lines: header table; verdict
line **PASS** or **CHANGES NEEDED (c/h/m/l)**; findings table (id, severity, file:line, what, reproducer + observed
output, invariant, proposed fix); closure results; guard results. Finish with exactly
`hc send t5g 'w78-review-app: DONE <PASS|CHANGES NEEDED> <c/h/m/l>'` — then stop.
