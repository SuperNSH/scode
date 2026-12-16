# W41c — `w41c-nsh-remeasure`: paired, low-load re-measurement of the W41 nsh spike (ADR-0013 evidence)

| | |
|---|---|
| Status | active |
| Owner | orchestrator (t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/w41-nsh-document.md` (the W41 numbers ran under different load before vs after — "treat ratios as upper bounds"), `research/probes/w41-nsh/` (replay driver, fixtures script, results), `docs/adr/0013-shared-editor-document.md` |

## Goal
Produce the paired table ADR-0013 cites: upstream `d972f1e` vs `scode/shared-document` (3 commits), **interleaved** on a
quiet box.

- Before checkout: `git -C /home/thragg/cache/nsh-fork worktree add $HOME/cache/w41c-base d972f1e` (or reuse
  `$HOME/cache/w41-base` if it exists and is at `d972f1e`); after: `/home/thragg/cache/nsh-fork` (branch
  `scode/shared-document`, clean — do not modify it; if dirty, use a worktree at its HEAD).
- Build both with identical settings as W41 (release, `CARGO_PROFILE_RELEASE_LTO=false`,
  `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16`, jobs 4) in **separate** target dirs (`$HOME/cache/w41c-base-target`,
  `$HOME/cache/nsh-fork-target`); build sequentially, each only when ≥ 4.5 GiB are available (`free -m`), never both at once.
- Run the W41 replay driver (`research/probes/w41-nsh/w41-replay.rs` + `generate_fixtures.py`, fixtures under
  `$HOME/cache/w41-fixtures` — regenerate if missing) for the 10 MiB/64 B fixture in modes 0–3, mid row, 3
  interleaved rounds (A-B-A-B-A-B), 400 edits/cell, starting each run only when 1-min load < 3 (wait up to 10 min);
  then the specials (1 MiB paste, newline, same-length replace, 1 000 cursors) and the size sweep (128 KiB/64 B,
  1 MiB/64 B, 10 MiB/1024 B, 10 MiB single line) once each, interleaved.
- Report per cell: CPU s per 1 000 edits (before, after, ratio, min of rounds), p50 ms, load at start/end, and
  the `acc_bytes/edit` flatten accounting. State clearly which cells are load-trusted.

## Rules
Read-only on `/home/thragg/cache/nsh-fork` and the scode repo except `research/notes/w41c-nsh-remeasure.md` and
`research/probes/w41-nsh/results/w41c/`. Never `/tmp` (`TMPDIR=$HOME/cache/tmp`). No subagents. `uptime` before/after
every run; p95 untrusted above load 3. No new numbers without the command that produced them (README line per cell).
Finish with exactly `hc send t5g 'w41c-nsh-remeasure: DONE <n_cells> <headline: CPU/1000 edits before→after at 10 MiB/64B mode 2, paired>'` — then stop.
