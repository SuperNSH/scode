# W66 — final confirmation audit of scode-app after W65 (identity-based pairing)

One read-only reviewer (ID `w66-review-app`), same rules as the W33–W60 audits.

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/w64-review-app.md` (+ `research/probes/w64-review-app/`), `research/notes/w65-fix-app.md`, `research/notes/w63-fix-app.md`, `research/notes/w57-fix-app.md`, `docs/adr/0013-shared-editor-document.md`, `specs/tla/SaveWatch.tla`, `~/.agents/skills/rust-fast-path-equivalence/SKILL.md` |

## Scope
1. **Closure.** Re-run every W64 probe against HEAD; a finding is VERIFIED only if the probe passes and its
   regression test is red on the merge's first parent (`becec10^1`).
2. **Attack W65.** The identity-based design end to end: pairing requires content identity with the document's
   last known disk content (try identical-content decoys, truncated/padded variants, hash collisions on short
   files, identity after the user edits and saves, identity across an encoding change on disk); backup holds
   keyed by content identity (a held backup's bytes copied elsewhere must still be refused; a genuinely new file
   with the same bytes as the backup is the documented trade-off — verify it is documented and consistent);
   the set-relative backup predicate (every composition you can think of: depth changes, nested backup-shaped
   components, backup-shaped names that are also the source's own components); the single-file fallback
   (rename + atomic replace + recreate chains; unrelated sibling remove+recreate; ambiguity → `RescanNeeded`).
3. **Anything missed.** This is the final confirmation: state explicitly whether any critical / high / medium
   remains anywhere you examined; list lows without blocking.
4. **Guards** as in the method section (expect the HEAD total / 0 failed / 6 ignored), plus the operation-model
   fuzz incl. extended trials (≥ 120 s).

## Method, verdict, report
Red-proof on the merge's first parent via a scratch worktree (`git worktree add $HOME/cache/w66-review-app-base <sha>`,
removed before finishing). Read-only on `crates/**`, `docs/**`, `specs/**`; write only `research/notes/w66-review-app.md`
and `research/probes/w66-review-app/**`. `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export
TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/w66-review-app-target; export CARGO_BUILD_JOBS=3`; build
only when ≥ 3 GiB are available; never two cargo builds at once; never `/tmp`; no subagents. Whole-workspace guard
once: `cargo test --workspace --no-fail-fast`, clippy `-D warnings`, fmt. Report ≤ 80 lines: header table; verdict
line **PASS** or **CHANGES NEEDED (c/h/m/l)**; findings table (id, severity, file:line, what, reproducer + observed
output, invariant, proposed fix); closure results; guard results. Finish with exactly
`hc send t5g 'w66-review-app: DONE <PASS|CHANGES NEEDED> <c/h/m/l>'` — then stop.
