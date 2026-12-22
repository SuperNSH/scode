# W74 — confirmation audit of scode-app after W73 (explicit-only renames, airtight)

One read-only reviewer (ID `w74-review-app`), same rules as the W33–W60 audits.

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/w72-review-app.md` (+ `research/probes/w72-review-app/`), `research/notes/w73-fix.md` (+ `research/probes/w73-fix/`), `research/notes/w71-pairing.md` (+ `research/probes/w71-pairing/`), `research/notes/w57-fix-app.md`, `docs/adr/0013-shared-editor-document.md`, `specs/tla/SaveWatch.tla`, `~/.agents/skills/rust-fast-path-equivalence/SKILL.md` |

## Scope
1. **Closure.** Re-run every W72 probe against HEAD; a finding is VERIFIED only if the probe passes and its
   regression test is red on the merge's first parent (`38fd507^1`).
2. **Attack W73.** The design is now: path changes only via an explicit kernel rename pair (cookie-matched,
   `from` = the document's current path, `to` inside root / not ignored / not backup-shaped) or `follow_move`;
   batches processed as units; one shared candidate scan outside the lock. Try to break each claim:
   (a) cookie pairing (cookies reused/zero/unavailable platforms → what happens? the documented single-candidate
   fallback: can it mis-pair? renames across watched directories with different cookies; `MOVED_FROM` in one
   debounce window and `MOVED_TO` in the next); (b) batch-unit processing (a document re-pathed then its new
   path removed in the same batch; two documents swapped; a rename chain ending outside the root; destination
   re-observation when the destination file is deleted before the batch ends); (c) the backup predicate
   (NFC/NFD, case folding with Turkish dotless i, German ß, suffix `~` vs legit `~notes.md`, `.orig` as a real
   source file name, numbered/timestamped false positives); (d) the shared scan (deadline inside hashing, a
   candidate appearing/disappearing during the scan, the tree revision counter missing a change, follow_move
   racing a save or a reconcile); (e) the single-file watcher `retarget` ordering and its failure modes;
   (f) vim/emacs/VS Code-style atomic saves end to end, clean and dirty; (g) the `SaveWatchMoves` amendment
   vs the code (anything allowed by one and forbidden by the other).
3. **Anything missed.** State explicitly whether any critical / high / medium / low remains anywhere you
   examined; the owner wants mediums and lows closed too, so list every low precisely with a probe.
4. **Guards** as in the method section (expect the HEAD total / 0 failed / 6 ignored), plus the operation-model
   fuzz incl. extended trials (≥ 120 s).

## Method, verdict, report
Red-proof on the merge's first parent via a scratch worktree (`git worktree add $HOME/cache/w74-review-app-base <sha>`,
removed before finishing). Read-only on `crates/**`, `docs/**`, `specs/**`; write only `research/notes/w74-review-app.md`
and `research/probes/w74-review-app/**`. `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export
TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/w74-review-app-target; export CARGO_BUILD_JOBS=3`; build
only when ≥ 3 GiB are available; never two cargo builds at once; never `/tmp`; no subagents. Whole-workspace guard
once: `cargo test --workspace --no-fail-fast`, clippy `-D warnings`, fmt. Report ≤ 80 lines: header table; verdict
line **PASS** or **CHANGES NEEDED (c/h/m/l)**; findings table (id, severity, file:line, what, reproducer + observed
output, invariant, proposed fix); closure results; guard results. Finish with exactly
`hc send t5g 'w74-review-app: DONE <PASS|CHANGES NEEDED> <c/h/m/l>'` — then stop.
