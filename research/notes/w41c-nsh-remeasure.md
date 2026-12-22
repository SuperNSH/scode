# W41c — paired, low-load re-measurement of the W41 nsh spike (ADR-0013 evidence)

| | |
|---|---|
| Task | w41c-nsh-remeasure |
| Before (A) | upstream `d972f1e` — `$HOME/cache/w41c-base` (detached worktree), target `$HOME/cache/w41c-base-target` |
| After (B) | `scode/shared-document` `390e80a` (3 commits, = `$HOME/cache/nsh-fork` HEAD, fork left clean) — `$HOME/cache/w41c-after` (detached worktree), target `$HOME/cache/nsh-fork-target` |
| Build | release, `CARGO_PROFILE_RELEASE_LTO=false`, `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16`, `-j 4`, `--locked --offline`, sequential, each started with ≥ 4.5 GiB `MemAvailable` (8.1 / 6.5 GiB); `TMPDIR=$HOME/cache/tmp` |
| Driver | `research/probes/w41-nsh/w41-replay.rs` (+4 lines, below), 400 edits/cell, fixtures `$HOME/cache/w41-fixtures` (W41's) |
| Design | A-B-A-B-A-B for modes 0-3 at the mid row of 10 MiB/64 B; then specials and the size sweep once each, A then B; every run started only at 1-min load < 3 (all 10 did: 2.34-2.95) |
| Results | `research/probes/w41-nsh/results/w41c/` — README (one command line per cell), 10 raw logs, `w41c-cells.tsv`, `w41c-specials.tsv`, driver + diff, runner |
| Headline | 10 MiB/64 B, mid, mode 2: **36.70 → 22.95 CPU s per 1 000 edits** (×0.63, min of 3 paired rounds; medians 39.40 → 23.53) |

## Paired table — 10 MiB/64 B, mid row, 400 edits, CPU s per 1 000 edits (process utime+stime)

| mode | A rounds (r1 / r2 / r3) | A min | B rounds (r1 / r2 / r3) | B min | ratio B/A (min) | medians A → B | p50 ms, min of rounds A → B |
|---|---|---|---|---|---|---|---|
| 0 none | 36.38 / 38.30 / 38.55 | **36.38** | 18.33 / 17.50 / 18.83 | **17.50** | **0.48** | 38.30 → 18.33 (0.48) | 16.12 → 6.81 |
| 1 selection listener | 37.55 / 37.95 / 37.98 | **37.55** | 32.63 / 25.25 / 25.10 | **25.10** | **0.67** | 37.95 → 25.25 (0.67) | 18.09 → 9.96 |
| 2 onChange | 41.55 / 36.70 / 39.40 | **36.70** | 22.95 / 23.53 / 23.75 | **22.95** | **0.63** | 39.40 → 23.53 (0.60) | 16.78 → 9.49 |
| 3 controlled | 59.53 / 58.30 / 58.30 | **58.30** | 36.45 / 33.63 / 30.20 | **30.20** | **0.52** | 58.30 → 33.63 (0.58) | 26.61 → 13.21 |

Round-to-round spread of CPU (max-min)/min: A 6.0 / 1.1 / 13.2 / 2.1 %, B 7.6 / 30.0 / 3.5 / 20.7 % (B's outliers are r1 of mode 1 and r1-r2 of mode 3; min-of-3 is the conservative read, and the median ratios land within 0.03 of the min ratios except mode 3: 0.58 vs 0.52). Direction: B < A in 24/24 mode cells.

Load (1-min avg at run start → end, from `uptime` in each log): A r1 2.53 → 7.41, B r1 2.73 → 3.38, A r2 2.65 → 4.03, B r2 2.95 → 3.33, A r3 2.82 → 4.35, B r3 2.78 → 3.12. The end values are the test's own load (below), not sibling load. Pair spacing (A start → B start): 4.7 min, 10 min, 3 min — every gap is the load gate waiting: B r2 started 15 s before its 10-min limit because a sibling burst kept 1-min load above 3 from 09:11 to 09:20 (5-/15-min averages 5.9 / 5.5 at its start vs 4.1 / 4.6 at A r2's).

Against W41 (single run under sibling load 2.5-8.7, mid row: 37.28 → 16.13 / 35.53 → 22.25 / 42.30 → 25.25 / 55.38 → 25.38, ratios 0.43 / 0.63 / 0.60 / 0.46): W41c's A min-of-3 sits at −2 % / +6 % / −13 % / +5 % of W41's A, and W41c's B min-of-3 at +9 % / +13 % / −9 % / +19 % of W41's single B run. So W41's ratios were upper bounds for modes 0, 1 and 3 and matched for mode 2: the paired, gated ratios are **0.48 / 0.67 / 0.63 / 0.52**. The W41 "median of first/mid/last" row (36.73 → 15.00 etc.) is not comparable (W41c measured mid only, as briefed).

Flatten accounting (`acc_bytes/edit`, identical A and B in all 42 cells): 10 485 760.5 at 10 MiB, 1 048 576.5 at 1 MiB, 131 072.5 at 128 KiB — the document plus half an edit (insert +1 B, backspace −1 B), with `acc_items/edit` 1.00 and `mount_items/edit` 10.0 (18.5 on the single-line fixture, 117.5 on the last row of 10 MiB/1024 B, both sides). So the accessibility binding still ships the full value once per accepted revision on both sides; the CPU that disappeared is the *second* full-document string (W41: `report_text` in every mode plus the accessibility `Arc<str>`; W41c B: one shared materialization in modes 1-3, accessibility only in mode 0). Mode 0 halving (×0.48) says the flatten was about half of the per-edit CPU at 10 MiB and nsh-base's DisplayMap/row layout is the other half — which is also why the remaining 17.5-30.2 s/1 000 stays. RSS at 10 MiB mid: A 200-277 MB, B 175-229 MB (one `Arc<str>` instead of two strings).

## Specials — 10 MiB/64 B, mode 2, mid (ms, one sample per side)

| action | A | B | B/A | W41 (A → B) |
|---|---|---|---|---|
| 1 MiB paste | 106.0 | 111.6 | 1.05 | 134 → 112 |
| newline | 30.6 | 27.2 | 0.89 | 37 → 23 |
| same-length replace | 39.9 | 11.4 | **0.29** | 29 → 11 |
| 1 000 cursors, type + undo | 81.0 | 49.7 | **0.61** | 118 → 67 |

Same-length replace and the 1 000-cursor type+undo reproduce W41 (B ≈ 11 ms and ≈ 50-67 ms). The 1 MiB paste does not move (±5 %, single sample; the paste itself — 1 MiB into the rope and the layout — dominates, one flatten is still shipped to accessibility on both sides). Newline is within single-sample noise. Load 2.87 / 2.58 at start and end.

## Size sweep — mode 2 (one round, A then B; CPU s per 1 000 edits, p50 ms)

| fixture / row | A | B | B/A | p50 A → B | acc/edit (both) |
|---|---|---|---|---|---|
| 128 KiB/64 B mid | 4.35 | 3.98 | 0.91 | 2.53 → 2.31 | 131 072.5 |
| 1 MiB/64 B first | 4.78 | 4.40 | 0.92 | 2.79 → 2.32 | 1 048 576.5 |
| 1 MiB/64 B mid | 6.90 | 6.43 | 0.93 | 3.11 → 2.75 | 1 048 576.5 |
| 1 MiB/64 B last | 6.55 | 5.95 | 0.91 | 2.62 → 2.30 | 1 048 576.5 |
| 1 MiB/64 B mid, mode 0 | 7.15 | 6.83 | 0.95 | 3.41 → 3.05 | 1 048 576.5 |
| 10 MiB/1024 B first | 56.75 | 29.88 | 0.53 | 50.4 → 16.2 | 10 485 760.5 |
| 10 MiB/1024 B mid | 38.03 | 23.98 | **0.63** | 19.6 → 11.7 | 10 485 760.5 |
| 10 MiB/1024 B last | 38.03 | 30.13 | 0.79 | 19.8 → 11.3 | 10 485 760.5 |
| 10 MiB single line mid | 614.4 | 583.7 | 0.95 | 326 → 308 | 10 485 760.5 |

Below 10 MiB the flatten is cheap and so is the delta (−5 to −9 %, within single-round noise; W41 had 128 KiB 5.33 → 4.63, 1 MiB mid 8.80 → 8.95). At 10 MiB/1024 B mid the ratio (0.63) matches the 64-byte headline; the "first" cell is inflated on A by post-mount highlight work still running in the process (56.8 vs 38.0 mid; W41 showed the same 52.5 vs 38.1), so read mid/last. The 10 MiB single-line case is unchanged (p50 326 → 308 ms, −5 %): one 10 MiB row per edit is row layout, not text materialization (W41: 587 → 611). Load at start/end: A 2.34 → 10.00, B 2.64 → 7.38 — the rise is the single-line cell's own threads (below).

## Which cells are load-trusted

- **CPU s per 1 000 edits, 24 mode cells: load-trusted.** Every run started at 1-min load < 3 (2.53-2.95), each A-B pair ran under the same sibling background minutes apart (above), CPU is the test process's own utime+stime (not wall), the round spread is ≤ 13 % (A) and ≤ 30 % (B, min-of-3 taken), and the direction is uniform (24/24). The 4 ratios above are the numbers ADR-0013 should cite.
- **Sizes (18 cells) and specials (8): trusted for direction, not for ±10 %.** Gate met at both starts; one round each; CPU direction uniform (9/9); the two "first" cells carry post-mount highlight work on both sides.
- **p95: untrusted in every run** by the brief's rule — the end-of-run 1-min load is > 3 in 8/10 runs. That load is the test's own: `w41c-special-sizes.loadtrace` (10 s `/proc/loadavg` samples) shows the 1-min average climbing from ~3 to 8-10 exactly while the 10 MiB single-line cell runs, on A and on B alike, with that cell's CPU/wall ≈ 1.6 — runnable/waking threads of the headless engine, not sibling CPU demand. The same self-load explains the mode runs' end values (3.1-7.4) and the gate waits between runs (the 5-/15-min averages of 4-6 are that decay plus my 08:48-09:00 builds). p50 is reported for shape (6.8-13.2 ms after vs 16.1-26.6 ms before at 10 MiB mid).
- The one A run that ended above 7 (A r1, 7.41) also has the highest A CPU of its round (mode 2 41.55); min-of-3 discards it on each side symmetrically.

## Deviations from the brief, and what happened

1. **After side from a worktree, not from `$HOME/cache/nsh-fork`.** The Rules make the fork read-only, and the driver must live in-tree (`crates/nsh-base/tests/base/w41_replay.rs` + one `mod` line in `tests/base/main.rs`). `$HOME/cache/w41c-after` is a detached worktree at `390e80a`, the fork's HEAD (`git diff` against the fork's working tree is empty); the fork itself is still clean at `390e80a` on `scode/shared-document`. Both worktrees carry exactly those two uncommitted changes and an unchanged `Cargo.lock`.
2. **Driver: 4 added lines** (`results/w41c/w41-replay-w41c.diff`): `W41_PART=modes` (the headline cells without the specials) and `W41_HEADLINE_POS=mid` (the brief asks for the mid row only). `scenario`, `run_pairs`, `special`, `cpu_secs` and the output format are untouched; with both variables unset the driver is W41's. The size sweep was run as the driver defines it (9 cells, including first/last rows and a mode-0 cell).
3. **After build reused W41's dependency artifacts** in `$HOME/cache/nsh-fork-target` (same metadata hash `2dbb860c9ed676c7`, same flags, same rustc 1.100.1 — cargo recompiled only the 5 workspace crates, 4m 55 s); the before target was fresh (7m 03 s).
4. **Memory gate, interim message.** For the first 10 minutes `MemAvailable` sat at 3.0-3.7 GiB because `/tmp` (tmpfs = RAM) was 99 % full with stale opencode target dirs (5.9 GiB). I sent t5g one interim `BLOCKED` note at 08:44 (not the DONE line); `/tmp` was freed by others by 08:47 and both builds then ran under the gate. I did not touch `/tmp` and used `TMPDIR=$HOME/cache/tmp` throughout.
5. `w41c-special-sizes.loadtrace`: its `test_pid`/`threads`/`cpu_pct`/`rss_mb` columns sampled the wrapper shell (my `pgrep -f` matched its own command line) — ignore them; the `load=` column is valid.

## For the owner (ADR-0013 citation)

At 10 MiB / 64 B, mid-row typing, paired A-B-A-B-A-B on a box gated at 1-min load < 3, CPU s per 1 000 edits, min of 3 rounds: no listener 36.4 → 17.5 (×0.48), selection listener 37.6 → 25.1 (×0.67), onChange 36.7 → 23.0 (×0.63), controlled 58.3 → 30.2 (×0.52). Same-length replace 39.9 → 11.4 ms, 1 000 cursors type+undo 81.0 → 49.7 ms, 1 MiB paste 106 → 112 ms (unchanged), newline 30.6 → 27.2 ms. The accessibility full-value fallback still costs one 10 MiB string per revision on both sides (`acc_bytes/edit` = document size), so step 3 of the brief remains the next lever; below 10 MiB and on the single-line 10 MiB fixture nothing material changes (row layout owns that). Remaining per-edit cost at 10 MiB (17.5-30.2 s/1 000) is nsh-base DisplayMap/row layout, as in W41.
