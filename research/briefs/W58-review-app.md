# W58 — closing re-audit of scode-app after W57 (`252d984`)

One read-only reviewer (ID w58-review-app), same rules as the W33–W53 audits.

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/ROOT-CORE-SUMMARY.md` §12, the notes named in your scope, `AGENTS.md`, `docs/project-structure.md`, `~/.agents/skills/rust-fast-path-equivalence/SKILL.md` |

## `w58-review-app` — scode-app after W57 (`252d984`)
Read: `research/notes/w55-review-app.md` (+ probes), `research/notes/w57-fix-app.md`, `research/notes/w54-fix-app.md`,
`research/notes/w52-fix-pairing.md`, `docs/adr/0013-shared-editor-document.md`, `specs/tla/SaveWatch.tla`.
1. **Closure.** Re-run every W55 probe against HEAD; VERIFIED only if the probe passes and its regression test is red on `252d984^1`.
2. **Attack W57.** The backup-rename predicate (`a~`, swap files, `#a#`, `.orig/.bak`, numbered/timestamped): it must
   never swallow a *genuine* rename to such a name (user renames a file to `x.orig` on purpose via the API or externally
   with no rewrite of the source), must not depend on batch timing, and must leave the backup file untouched; SaveAll
   re-check (a doc dirtied during the write is not closed; retry-once semantics; `delete_project` with such a doc);
   `Watcher::set_only` retarget on rename (old name stops firing, new name fires, no double delivery); the
   `IgnoreSet::empty()` single-file watch (no events from siblings); the shared save drain (no double write, dirty
   stays true if typing continues).
3. **Anything missed** across the shared path and the W40–W57 fix lineage.
4. **Guards** as in the method section (workspace 895/0/6 at `252d984`), plus the operation-model fuzz incl. extended trials (≥ 120 s).

## Method, verdict, report (this audit)
Red-proof on the merge's first parent via a scratch worktree (`git worktree add $HOME/cache/<ID>-base <sha>`,
removed before finishing). Read-only on `crates/**`, `docs/**`, `specs/**`; write only `research/notes/<ID>.md`
and `research/probes/<ID>/**`. `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export
TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/<ID>-target; export CARGO_BUILD_JOBS=3`; build
only when ≥ 3 GiB are available; never two cargo builds at once; never `/tmp`; no subagents. Whole-workspace guard
once: `cargo test --workspace --no-fail-fast` (expect 895 passed / 0 failed / 6 ignored at `252d984`), clippy
`-D warnings`, fmt. Report ≤ 80 lines: header table; verdict line **PASS** or **CHANGES NEEDED (c/h/m/l)**;
findings table (id, severity, file:line, what, reproducer + observed output, invariant, proposed fix); closure
results; guard results. Finish with exactly `hc send t5g '<ID>: DONE <PASS|CHANGES NEEDED> <c/h/m/l>'` — then stop.
