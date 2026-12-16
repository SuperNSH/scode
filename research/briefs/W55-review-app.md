# W55 — closing re-audit of scode-app after W54 (`7909e1c`)

One read-only reviewer (ID w55-review-app), same rules as the W33–W53 audits.

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/ROOT-CORE-SUMMARY.md` §12, the notes named in your scope, `AGENTS.md`, `docs/project-structure.md`, `~/.agents/skills/rust-fast-path-equivalence/SKILL.md` |

## `w55-review-app` — scode-app after W54 (`7909e1c`)
Read: `research/notes/w53-review-app.md` (+ probes), `research/notes/w54-fix-app.md`, `research/notes/w51-fix-app.md`,
`research/notes/w52-fix-pairing.md`, `docs/adr/0013-shared-editor-document.md`, `specs/tla/SaveWatch.tla`.
1. **Closure.** Re-run every W53 probe against HEAD; VERIFIED only if the probe passes and its regression test is red on `7909e1c^1`.
2. **Attack W54.** The one-snapshot `mark_saved_current` on every save/reload/save_as path (a keystroke between write and mark must stay dirty; a reload marks only `delta.to`); the parent-dir watch for detached RO docs (rename-over, delete, recreate, watch survives, no events for siblings); in-place conversion only when clean-or-source-dirty; refused clean reload advancing `disk_rev` without rebase (KeepMine+Save semantics); the EOL-normalized disk-vs-editor compare at fresh shared open (false conflicts on BOM/CRLF/mixed EOL must not appear); `find_late_pair` bounded by the root; `read_dir_bounded` (bound + ordering + no sorting of huge directories); null prepareRename.
3. **Anything missed** across the whole shared path and the W40–W54 fix lineage.
4. **Guards** as in the method section (workspace 878/0/6 at `7909e1c`), plus the operation-model fuzz incl. extended trials (≥ 120 s).

## (coords closed in W53b: PASS 0/0/0/2 — not in scope)

## Method, verdict, report (this audit)
Red-proof on the merge's first parent via a scratch worktree (`git worktree add $HOME/cache/<ID>-base <sha>`,
removed before finishing). Read-only on `crates/**`, `docs/**`, `specs/**`; write only `research/notes/<ID>.md`
and `research/probes/<ID>/**`. `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export
TMPDIR=$HOME/cache/tmp; export CARGO_TARGET_DIR=$HOME/cache/<ID>-target; export CARGO_BUILD_JOBS=3`; build
only when ≥ 3 GiB are available; never two cargo builds at once; never `/tmp`; no subagents. Whole-workspace guard
once: `cargo test --workspace --no-fail-fast` (expect 878 passed / 0 failed / 6 ignored at `7909e1c`), clippy
`-D warnings`, fmt. Report ≤ 80 lines: header table; verdict line **PASS** or **CHANGES NEEDED (c/h/m/l)**;
findings table (id, severity, file:line, what, reproducer + observed output, invariant, proposed fix); closure
results; guard results. Finish with exactly `hc send t5g '<ID>: DONE <PASS|CHANGES NEEDED> <c/h/m/l>'` — then stop.
