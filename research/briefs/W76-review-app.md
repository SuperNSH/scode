# W76 — confirmation audit of scode-app after W75

One read-only reviewer (ID `w76-review-app`), same rules as the W33–W60 audits.

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/w74-review-app.md` (+ `research/probes/w74-review-app/`), `research/notes/w75-fix.md` (+ `research/probes/w75-fix/`), `research/notes/w73-fix.md`, `research/notes/w57-fix-app.md`, `docs/adr/0013-shared-editor-document.md`, `specs/tla/SaveWatch.tla`, `~/.agents/skills/rust-fast-path-equivalence/SKILL.md` |

## Scope
1. **Closure.** Re-run every W72 probe against HEAD; a finding is VERIFIED only if the probe passes and its
   regression test is red on the merge's first parent (`cd1fa8e^1`).
2. **Attack W75.** New surface: the conditional unlocked apply (`DocStamp` on `mirror_rev`/path/`disk_hash`;
   try a save, an edit, an LSP resync, a `follow_move`, a reopen and a trust change landing inside the window),
   the whole-batch `FsBatch` across chunks (≥ 257 events, several renames per chunk, chunk boundary inside a
   chain), the rename fixpoint (long chains, a chain that meets a swap, a rename back to the original path,
   cycles), no cookie-less pairing (what *does* happen to cookie-less halves on a backend without cookies:
   surfaced, never joined), JetBrains shapes (`___jb_old___` at any depth, `.jb_old/` directory, false
   positives such as a user file literally named `notes___jb_tmp___`), the backup predicate and vim/emacs
   saves end to end again.
3. **Anything missed.** State explicitly whether any critical / high / medium / low remains anywhere you
   examined; the owner wants mediums and lows closed too, so list every low precisely with a probe.
4. **Guards** as in the method section (expect the HEAD total / 0 failed / 6 ignored), plus the operation-model
   fuzz incl. extended trials (≥ 120 s).

## Method, verdict, report
Red-proof on the merge's first parent via a scratch worktree (`git worktree add $HOME/cache/w76-review-app-base <sha>`,
removed before finishing). Read-only on `crates/**`, `docs/**`, `specs/**`; write only `research/notes/w76-review-app.md`
and `research/probes/w76-review-app/**`. `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export
TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/w76-review-app-target; export CARGO_BUILD_JOBS=3`; build
only when ≥ 3 GiB are available; never two cargo builds at once; never `/tmp`; no subagents. Whole-workspace guard
once: `cargo test --workspace --no-fail-fast`, clippy `-D warnings`, fmt. Report ≤ 80 lines: header table; verdict
line **PASS** or **CHANGES NEEDED (c/h/m/l)**; findings table (id, severity, file:line, what, reproducer + observed
output, invariant, proposed fix); closure results; guard results. Finish with exactly
`hc send t5g 'w76-review-app: DONE <PASS|CHANGES NEEDED> <c/h/m/l>'` — then stop.
