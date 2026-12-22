# W72 — confirmation audit of scode-app after W71 (explicit-only external renames)

One read-only reviewer (ID `w72-review-app`), same rules as the W33–W60 audits.

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/w66-review-app.md` (+ `research/probes/w66-review-app/`), `research/notes/w71-pairing.md` (+ `research/probes/w71-pairing/`), `research/notes/w57-fix-app.md`, `docs/adr/0013-shared-editor-document.md`, `specs/tla/SaveWatch.tla`, `~/.agents/skills/rust-fast-path-equivalence/SKILL.md` |

## Scope
1. **Closure.** Re-run every W66 probe against HEAD under the W71 contract; a finding is VERIFIED only if the
   probe passes and its regression test is red on the merge's first parent (`HEAD^1`).
2. **Attack W71 (explicit-only).** The design claims there is no automatic following of unexplained removals
   any more. Try to break that claim: (a) explicit `Renamed(from = doc path, to)` with every destination shape
   (backup-shaped components at any depth, case-insensitive look-alikes, unicode normalization, symlinks,
   destinations outside the root, read-only docs, dirty docs); (b) collapsed batches where the watcher pairs
   `MOVED_FROM/MOVED_TO` wrongly (two renames in one batch, rename + create at the old name, a rename whose
   `from` is another document's path); (c) the bounded `MoveCandidates` scan (budget exhausted, candidate
   outside root, candidate that is a directory, a candidate that disappears before `follow_move`, a
   `follow_move` onto a backup-shaped or non-candidate path, concurrent `follow_move` + save, a dirty doc);
   (d) `reconcile_moves` (no polling thread exists; event dedup; focus storms); (e) vim/emacs/VS Code-style
   atomic saves end to end (`4913 → f`, `f → f~`, `.tmp → f`, `f → f.bak` + new `f`): clean reloads, dirty
   conflicts, never a mis-pair; (f) `Watcher::retarget` and the single-file watcher's `RescanNeeded` on every
   non-explicit shape; (g) the `SaveWatchMoves` model vs the implementation (does the spec allow anything the
   code forbids or vice versa?).
3. **Anything missed.** State explicitly whether any critical / high / medium / low remains anywhere you
   examined; the owner wants mediums and lows closed too, so list every low precisely with a probe.
4. **Guards** as in the method section (expect the HEAD total / 0 failed / 6 ignored), plus the operation-model
   fuzz incl. extended trials (≥ 120 s).

## Method, verdict, report
Red-proof on the merge's first parent via a scratch worktree (`git worktree add $HOME/cache/w72-review-app-base <sha>`,
removed before finishing). Read-only on `crates/**`, `docs/**`, `specs/**`; write only `research/notes/w72-review-app.md`
and `research/probes/w72-review-app/**`. `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export
TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/w72-review-app-target; export CARGO_BUILD_JOBS=3`; build
only when ≥ 3 GiB are available; never two cargo builds at once; never `/tmp`; no subagents. Whole-workspace guard
once: `cargo test --workspace --no-fail-fast`, clippy `-D warnings`, fmt. Report ≤ 80 lines: header table; verdict
line **PASS** or **CHANGES NEEDED (c/h/m/l)**; findings table (id, severity, file:line, what, reproducer + observed
output, invariant, proposed fix); closure results; guard results. Finish with exactly
`hc send t5g 'w72-review-app: DONE <PASS|CHANGES NEEDED> <c/h/m/l>'` — then stop.
