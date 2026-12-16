# W60 — closing re-audit of scode-app after W59 (`4f26948`)

One read-only reviewer (ID w60-review-app), same rules as the W33–W53 audits.

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/ROOT-CORE-SUMMARY.md` §12, the notes named in your scope, `AGENTS.md`, `docs/project-structure.md`, `~/.agents/skills/rust-fast-path-equivalence/SKILL.md` |

## `w60-review-app` — scode-app after W59 (`c83e411`)
Read: `research/notes/w58-review-app.md` (+ probes), `research/notes/w59-fix-app.md`, `research/notes/w57-fix-app.md`,
`research/notes/w52-fix-pairing.md`, `docs/adr/0013-shared-editor-document.md`, `specs/tla/SaveWatch.tla`.
1. **Closure.** Re-run every W58 probe against HEAD; VERIFIED only if the probe passes and its regression test is red on `c83e411^1`.
2. **Attack W59.** The unified backup predicate across *every* pairing arm (exact `Renamed`, unpaired same-batch,
   cross-batch, directory pairing, `find_late_pair`) — try every shape with dirty and clean docs, with the source
   rewritten vs absent, with the backup created before vs after the rewrite, and with names that merely look like
   backups (`x.orig` as a genuine user rename: the documented trade-off must hold exactly as written); the same-batch
   single-file retarget (rename + write, old-name recreation noise); the shared `save_as` drain (one write, dirty
   stays true under continued typing).
3. **Anything missed** across the shared path and the W40–W59 fix lineage. This is the closing audit: say
   explicitly whether any critical/high remains anywhere you looked.
4. **Guards** as in the method section (workspace 906 passed / 0 failed / 6 ignored at `4f26948`), plus the
   operation-model fuzz incl. extended trials (≥ 120 s).

## Method, verdict, report (this audit)
Red-proof on the merge's first parent via a scratch worktree (`git worktree add $HOME/cache/<ID>-base <sha>`,
removed before finishing). Read-only on `crates/**`, `docs/**`, `specs/**`; write only `research/notes/<ID>.md`
and `research/probes/<ID>/**`. `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export
TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/<ID>-target; export CARGO_BUILD_JOBS=3`; build
only when ≥ 3 GiB are available; never two cargo builds at once; never `/tmp`; no subagents. Whole-workspace guard
once: `cargo test --workspace --no-fail-fast` (expect 906 passed / 0 failed / 6 ignored at `4f26948`), clippy
`-D warnings`, fmt. Report ≤ 80 lines: header table; verdict line **PASS** or **CHANGES NEEDED (c/h/m/l)**;
findings table (id, severity, file:line, what, reproducer + observed output, invariant, proposed fix); closure
results; guard results. Finish with exactly `hc send t5g '<ID>: DONE <PASS|CHANGES NEEDED> <c/h/m/l>'` — then stop.
