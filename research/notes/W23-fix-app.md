# W23-fix — close the W22 review findings for app
| Status | Done — 3 CLOSED / 0 PARTIAL / 0 DEFERRED (0 critical / 0 high / 0 medium / 3 low) |
| Owner | W23-fix-app agent |
| Last updated | 2026-12-15 |
| Depends on | `research/notes/W22-review-app.md`, `research/briefs/W23-fix-app.md` |
Method/env: session worktree `scode-wt-w23-fix-app` @ 02165fc, branch `opt/w23-fix-app` (brief-named `scode-wt-w8-fix-app` absent; this tree carries the W22 review, same situation as W21); `TMPDIR=$HOME/cache/tmp`, `CARGO_TARGET_DIR=$HOME/cache/w15-app-target`; every regression test below was run red on the pre-fix tree first (assertion quoted), then green after the fix. Scratch fuzz under `$HOME/cache/w15-app` (deleted after).

| # | severity | verdict | fix (file:line) | regression test (name + failing assertion seen on pre-fix code) |
|---|---|---|---|---|
| W22-L3 | LOW | CLOSED | Offer store moved into the stamp lock hold (`crates/scode-app/src/features.rs:1318`): one lock hold reads rev freshness + live trust, then the single post-rev-check cancel flag, and stores only if all pass; revoke clears offers under the same lock, so store-vs-revoke serialize and a cancelled/revoked completion leaves no stored offer to resurrect on re-trust | `w22_l3_cancelled_offer_does_not_resurrect_after_retrust_regression` (`features.rs:1756`, task lock-parked at the store like W20-L1): "W22-L3 regression: code-action offer cancelled by revocation resurrected after re-trust: apply_code_action(0) returned Ok(Ok(Edits([TextEdit { start_utf16: 0, end_utf16: 1, new_text: \"FIXED\" }]))) and mutated the mirror to \"FIXEDn main() {}\\n\" (wait() was Err(Cancelled))" |
| W22-L1 | LOW | CLOSED | `identity_positive` (`crates/scode-app/src/poll.rs:138`: known-equal ino, dev/created not differing) accepted in the file-form pairing filter (`poll.rs:418`) alongside same-parent/same-name; `identity_allows` veto and unique-candidate rule unchanged | `w22_l1_external_move_plus_rename_repaths_regression` (`tests/app.rs:3522`): "W22-L1 regression (shape D): save+external move+rename stranded the doc (path stuck at \".../proj/d1.rs\", conflict DeletedOnDisk, model \".../proj/sub/d1_final.rs\")" (shape-D assert fires first pre-fix; shape-B api+ext cases in the same test run post-fix) |
| W22-L2 | LOW | CLOSED | Hash-equal present-file branch settles `deleted` (`poll.rs:461`): clears `deleted`, recomputes `conflict = disk_rev != base_rev` (mirror `settle_deleted_after_repath`); the dirty-changed present branch also clears `deleted` (`poll.rs:484`) so the banner becomes ChangedOnDisk | `w22_l2_identical_recreate_clears_deleted_regression` (`tests/app.rs:3674`): "W22-L2 regression: identical recreate left the clean doc DeletedOnDisk (conflict DeletedOnDisk, file present: true)" |

Fuzz re-run (scratch naive-model harness, deleted after; model asserts path/conflict/dirty/text/disk after every op + settle-quiescence, session-reopen on clean trials; CA probe re-runs reviewer probe-ca):
- Ops phase (seed 20261215, 190s budget / 198s wall): 25 trials / 400 ops / 0 violations (PATH/CONFLICT/TEXT/DIRTY/DISK/SAVE all 0). Ops: edit/save/ext-write/ext-delete/recreate-same+diff/ext-rename same-dir+move+move-rename/save-then-move-rename/api-rename/api+ext chain/delete+create-twin/KeepMine/folder-rename.
- CA phase (seed 20261216, 190s): 10589 iterations (cancel/revoke modes ~80%, delay 0-12ms) / 622 cancelled deliveries / 0 resurrects (reviewer probe-ca pre-fix: 400 iters, 15 resurrects).
- First ops run recorded 7 SESSION_MISMATCH (text only): the harness expected the dirty mirror after reopen, but session restore re-reads tabs from disk by design (TabState = paths only, `project.rs:606`; dirty recovery is the separate BackupOffered flow). Expectation corrected to disk content; the identical op sequence re-ran 0 violations. Not an app defect, no app code changed for it.

| Bench (Divan, median of 100, `cargo bench -p scode-app`) | before | after | budget | verdict |
|---|---|---|---|---|
| edit_echo_overhead_1mb | 1.728 ms | 1.737 ms (+0.5%) | <=2 ms | PASS |
| facade_roundtrip_completion | 245.7 us | 235.1 us (-4.3%) | <=5 ms | PASS |
| find_in_document_1mb_regex | 593.5 us | 604.9 us (+1.9%) | <=20 ms | PASS |
| highlight_after_typing_1k | 1.257 ms | 1.297 ms (+3.2%) | <=2 ms | PASS |
| open_document_10mb | 41.81 ms | 37.87 ms (-9.4%) | <=150 ms | PASS |
| open_project_100k_to_first_rows | 181.5 ms | 180.4 ms (-0.6%; fastest 59.56 -> 30.6 ms) | <=100 ms | MISSED both — pre-existing L6 gap, no regression |
| quick_open_100k | 36.08 ms | 37.85 ms (+4.9%) | p95 <=50 ms | PASS by median |
| save_document_1mb | 11.45 ms | 11.82 ms (+3.2%) | <=20 ms | PASS |
Direct 100k open->first-rows = the `open_project_100k_to_first_rows` bench (100 samples per run, >=10 required). First after-run showed find/open-10mb medians +23%/+32% on untouched paths; immediate rerun (load avg 9.39) returned every bench to within +/-10% of baseline — shared-box drift, not a fix effect.

Verify: `cargo fmt -p scode-app -- --check` clean; `cargo test -p scode-app` PASS (lib 8 + integration 56); `cargo test -p scode-app --test real_server -- --ignored` PASS (1); `cargo clippy -p scode-app --all-targets -- -D warnings` clean; `RUSTDOCFLAGS="-D warnings" cargo doc -p scode-app --no-deps` clean; `cargo test --workspace --no-fail-fast` 645 passed / 0 failed / 5 ignored (642 baseline + 3 new; first run 644/1 — untouched `scode-workspace` watch test flaked under load, isolated 3/3 pass, rerun green). `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` kept, no new panics, no public API change, dependency direction unchanged (`cargo tree -p scode-app --depth 1`: parking_lot, regex, scode-{doc,index,languages,lsp,proto,search,syntax,workspace}, tokio — identical to W21).

## For the owner
- PRD 090 section 3 (pairing): add "A destination whose known identity positively matches (equal ino, no differing dev/created) may pair across a parent+filename change." (Rust implements this in W23; docs amendment pending owner.)
- PRD 060 section 6 (code actions): add "An in-flight request cancelled/revoked before completion must not store an offer; store only when still uncancelled and rev-fresh at store time." (Implemented as the rev+live-trust+flag-gated store in the stamp lock hold.)
- PRD 090 section 6 (recreate): add "Identical recreate at the same path (hash == disk_hash) clears DeletedOnDisk; a dirty buffer then shows its normal dirty state." (Implemented in the hash-equal present-file branch.)

## Disagreed / scope notes
- The brief template names findings from other crates' reviews (lsp C1/M3/M4, syntax H1, ws-index H1/H2, workspace L6); `W22-review-app.md` contains only W22-L1..L3 for scode-app. Executed exactly those three (L3 first, per task order); edits limited to `crates/scode-app/**`. No `docs/` or `specs/` edits made.
- L2 dirty-changed recreate clearing `deleted` goes one step past the identical-content sketch: the file is present, so DeletedOnDisk is the wrong banner; the reviewer probe-recreate included the dirty-different case.
- L1 trade-off carried from the reviewer sketch: identity-positive pairing widens the W20-L4 residual slightly — a same-tick delete+create with inode reuse, identical hash, and a colliding created tick across both parent and name can now pair (previously blocked by parent/name). The identity veto still blocks every proven-different destination.
- The 100k first-rows median (~180 ms vs 100 ms budget) remains the open L6 item, unchanged by W23.
