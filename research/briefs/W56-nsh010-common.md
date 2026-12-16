# W56 — NSH v0.10.0 evaluation swarm (common rules)

| | |
|---|---|
| Status | active |
| Owner | orchestrator (terminal t5g) |
| Last updated | 2026-12-16 |
| Depends on | `docs/adr/0013-shared-editor-document.md`, `research/notes/w41-nsh-document.md`, `research/notes/W42-bridge-plan.md`, `research/notes/w29-bind.md`, `research/supercode-optimizations-brief.md`, `docs/prd/080-ui-nsh.md`, `docs/prd/0009-desktop-backend.md` |

## Why
Upstream tagged `v0.10.0` on 2026-12-16 (224 commits after our checkout `d972f1e`): new editor work, a Web/Wasm
reactive batch, WebGPU views in the browser, nshm packaging changes. The owner wants to move to 0.10 and know
exactly what in it benefits Supercode. Your brief names your ID and scope.

## Checkouts (read-only unless your brief says otherwise)
- `v0.10.0` worktree: `/home/thragg/cache/nsh-010` (tag `138a434c0`), our old checkout `d972f1e` at
  `/home/thragg/nsh/scode/references/nsh` (for diffs: `git -C /home/thragg/cache/nsh-010 diff d972f1e v0.10.0 -- <paths>`).
- The scode repo `/home/thragg/nsh/scode` is read-only except the paths your brief allows.

## Rules
- Cite `file:line` at `v0.10.0` for every claim; quote the commit (`hash`, PR #) for every change you describe; label
  anything you could not verify as **assumed**. No performance numbers without the command and the box state.
- Read the relevant `docs/dev/*.md` of 0.10 in full before the code (they changed too: diff them).
- Every shell: `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"; export TMPDIR=$HOME/cache/tmp`
  (never `/tmp`). `CARGO_BUILD_JOBS=4`; builds only when ≥ 4 GiB are available (`free -m`), never two at once.
  No subagents. No `docs/` or `specs/` edits in the scode repo.
- Report `research/notes/<ID>.md` (≤ 100 lines, tables over prose): header table; findings with hashes and
  file:line; a "Benefits Supercode" table (feature → what it gives us → which ADR/PRD/wave it changes →
  confidence); "Risks / breaking" table; "For the owner" (one decision per line). Finish with exactly
  `hc send t5g '<ID>: DONE <one-line headline>'` — then stop.
