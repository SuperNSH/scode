# W56 — `w56-nsh010-migrate`: rebase the ADR-0013 fork onto v0.10.0 and re-measure

Depends on: W56 common; the fork `/home/thragg/cache/nsh-fork` (branch `scode/shared-document` = 3 commits over
`d972f1e`: `f7aac40` EditBatch publication, `63adc02` EditorDocument, `390e80a` shared `Arc<str>` per content version);
`research/probes/w41-nsh/` (replay driver `w41-replay.rs`, fixtures script, results); `research/notes/w41-nsh-document.md`,
`research/notes/w41c-nsh-remeasure.md`.

1. In the fork: `git fetch origin tag v0.10.0`; create branch `scode/shared-document-0.10` from `v0.10.0`; cherry-pick
   the three commits in order; resolve conflicts keeping upstream 0.10 behaviour (reset the index per upstream and
   re-apply our hunks); commit each with its original message + `(rebased on v0.10.0)`. Record every conflict hunk.
2. Build and test: `cargo test --release -p nsh-base --lib editor::` and `--test base editor::` on the rebased branch
   (build settings as W41: `CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16`,
   `CARGO_TARGET_DIR=$HOME/cache/nsh-fork-target`, jobs 4, only when ≥ 4 GiB are free). All green, or report exactly
   what 0.10 changed that breaks a patch (and fix it in the patch if it is ours).
3. Re-measure paired, interleaved (A-B-A-B-A-B), low load (< 3): A = `v0.10.0` (worktree `/home/thragg/cache/nsh-010`),
   B = rebased branch; the W41 replay driver (adapt it to 0.10 if the controller API moved): 10 MiB/64 B modes 0–3
   mid row, 400 edits/cell, the specials, the size sweep. Report CPU s per 1 000 edits (min of rounds, medians), p50 ms,
   `acc_bytes/edit`, load per run. State whether 0.10 itself moved the baseline (0.9 `d972f1e` → 0.10) for our fixtures.
4. Export: `git format-patch v0.10.0..scode/shared-document-0.10 -o /home/thragg/nsh/scode/research/probes/w41-nsh/patches-0.10/`;
   write `research/notes/w56-nsh010-migrate.md` (≤ 80 lines): conflicts table, test results, the paired table, the
   0.9→0.10 baseline delta, "For the owner" (pin 0.10 + rebased branch; upstream PR split unchanged or changed).
Finish with exactly `hc send t5g 'w56-nsh010-migrate: DONE <n_commits> <headline: CPU/1000 edits 0.10 → rebased at 10 MiB mode 2>'` — then stop.
