# w60-review-app — closing re-audit of scode-app after W59 (`c83e411`)

| | |
|---|---|
| Status | DONE — CHANGES NEEDED (0c/0h/2m/0l) |
| Owner | w60-review-app agent (orchestrator t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/briefs/W60-review-app.md`, `research/notes/ROOT-CORE-SUMMARY.md` §12, `w58-review-app.md` (+ probes), `w59-fix-app.md`, `w57-fix-app.md`, `w52-fix-pairing.md`, `docs/adr/0013-shared-editor-document.md`, `specs/tla/SaveWatch.tla` |

Verdict: **CHANGES NEEDED (0c/0h/2m/0l)** — W58 closure is VERIFIED (probe green at HEAD; W59 regression tests red on `c83e411^1`), and no critical/high remains anywhere examined; two medium holes remain in W59: the backup predicate misses a backup-shaped **directory** rename when per-file events follow, and the single-file watcher silently drops a same-batch rename followed by an atomic replace of the new name.

| id | sev | file:line | what | reproducer + observed output | invariant | proposed fix |
|---|---|---|---|---|---|---|
| W60-01 | medium | `crates/scode-app/src/poll.rs:616-619,799-803,852-854` | Directory backup-shaped renames bypass `pair_destination`: the exact `Renamed` hold and the unpaired file/dir arms only compare immediate source/dest basenames. A doc under `d/a.txt` when `d` is renamed to backup-shaped `d~` follows to `d~/a.txt` (Clean, dirty kept) when per-file events for `d~/a.txt` follow the directory event (or appear in the unpaired `Removed(d)+Created(d~)+Created(d~/a.txt)` batch); next save writes into the backup dir | `w55-review-app-probe w60` (`logs/w60-run3.txt`): `FAIL w60-attack-dir-backup-rename-with-per-file-event-{dir-first,file-first}-dirty{false,true} path=a.txt view=Clean dirty=false text="v1\n" backup="v1\n"`; `FAIL w60-attack-dir-backup-unpaired-per-file-events-dirty{false,true} path=a.txt (is_backup=true) view=Clean dirty=true text="USER EDITS 0\n" backup="v1\n"` (real-watcher folder rename alone passes: `w60-dir-backup-real-watcher-rename-stays-deleted-at-source`) | a doc follows the real file, never its backup; backup untouched; predicate emission-shape/timing independent (090 §6, SaveWatch, W55-01/W58-01); the documented genuine-rename-to-backup-name trade-off must hold for directory names too | extend `is_backup_destination`/pairing to ancestor path components: reject a destination under any backup-shaped rename of a doc ancestor (same grandparent + backup basename), and keep a backup-held directory mapping so later per-file events under `d~` cannot repath docs still at `d`; add exact+unpaired dir rename with per-file event tests (clean/dirty) and fuzz generator shapes |
| W60-02 | medium | `crates/scode-workspace/src/watch.rs:1163-1194` | Same-batch single-file `rename A->B` followed by an atomic replace of B (`write tmp; rename tmp->B`) produces an empty watcher batch (`Batch([])`), leaves `only` at A and emits no event: the retarget loop sees no `Renamed` naming A in `raw`, then the `only` retain drops the events at B; a detached RO doc stays at A Clean with stale text while disk B has v2 (silent miss). In-place write after rename (W59) still passes | `w55-review-app-probe w60`: `FAIL w60-attack-detached-ro-same-batch-rename-and-atomic-replace-reloads-new-text installed=true path="watched.txt" only=Some(Some(".../watched.txt")) text="v1\n" disk="v2\n" view=Clean events=[]`; `logs/w60-diag.txt` `INFO w60-atomic-diag only=.../a.txt batches=["Batch([])"]` (control with 150 ms between rename and replace: `w60-atomic-diag3 only=.../b.txt batches=[Renamed(a->b), Created(b)]`) | `watch.rs:5-6` "never a silent miss"; same-batch single-file retarget follows the rename and reports the write (W58-03/W59) | preserve old->new for single-file watches when the destination is overwritten in the same debounce window (avoid debouncer-full rename-cache collapse that drops `From(A)`, or translate From/To endpoints directly); add a `convert` fallback when `only` no longer exists and the filtered batch would be empty (retarget by preserved identity or emit `RescanNeeded`); add atomic-replace same-batch regression tests |

## Closure (W58 probes at HEAD; W59 tests at `c83e411^1`)

| Check | Result |
|---|---|
| W58 main probe rebuilt from HEAD (`logs/probe-main-run1.txt`) | **64 PASS / 0 FAIL / 8 INFO**, exit 0 |
| W58 `w58` group (`logs/probe-w58-final.txt`) | **29 PASS / 0 FAIL**, exit 0 |
| W53 closure `prepfalse-rename`/`prepnull-rename` and W48 closure `prepfalse-rename` | exit 0 |
| Red-proof worktree at `c83e411^1` = `388b535` (`red-proof.sh`, removed) | `w59_fix_app` **2 passed / 2 failed** (w58_03, w58_04 red); poll `w59_tests` **2 passed / 3 failed** (unpaired same/cross/find_late_pair red); watch **0 passed / 2 failed**; w58_02 decision pins + exact-arm control pass on parent by design |

## Guards

PLACEHOLDER_GUARDS

## Files written

Only `research/notes/w60-review-app.md` and `research/probes/w60-review-app/**`; worktree `$HOME/cache/w60-review-app-base` removed; no crates/docs/specs edits.
