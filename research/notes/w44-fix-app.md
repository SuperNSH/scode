# W44 fix — scode-app (+ workspace trust, index ignore set) (W40 rows 01–11)

| | |
|---|---|
| Status | complete (11/11 rows shipped, 0 reverted) |
| Owner | w44-fix-app agent for orchestrator (t5g) |
| Last updated | 2026-12-16 |
| Depends on | research/briefs/W44-fix-app.md, research/notes/w40-review-app.md (+ research/probes/w40-review-app/) |
| Branch | opt/w44-fix-app (worktree scode-wt-w44-fix-app, base 4040ce2) |

Method: prior sessions left the fixes + red-first tests on disk uncommitted; this session audited the full diff row by row, fixed one test compile bug ( `StoragePaths::new` → `with_root` in `restore_does_not_apply_unvalidated_tab_override`), quoted red on the pre-fix tree for every row, then re-verified. All cargo sequential, `CARGO_BUILD_JOBS=3`, dedicated target `$HOME/cache/w44-target` (the shared `merge-target` served stale artifacts from other checkouts — phantom `decision_for`/`CompletionOut` errors — switched after first green attempt), `TMPDIR=$HOME/cache/tmp`, never `/tmp`. Before every cargo invocation: wait in 10 s steps (≤10 min) until `free -m` available ≥ 3072 MiB (sibling compiling nsh-base alternated with this guard).

## Rows

| row | fix (post-fix location) | red on pre-fix tree (observed) |
|---|---|---|
| W40-01 CRITICAL | `update_settings(lsp_enabled=true)` calls `attach_clients_to_live_trusted()` (`intel.rs:291`); attach extracted from `trust()` and filters `trust.is_trusted` + rechecks live trust under lock (`project.rs:977`); TrustStore never mutated | `settings-lsp-enabled-true-does-not-grant-trust`: left `Trusted{parent:…/proj}` right `Untrusted`; `settings-true-after-revoke-does-not-retrust`: same flip |
| W40-02 HIGH | `TrustStore::decision_for` longest-prefix `Option<(path,bool)>` incl. explicit false (`trust.rs:283`, `is_trusted` rederived from it); `trust_state` maps `Some(false)`→`Untrusted`, `None`→`Undecided` (`gaps.rs:898`) | `trust_state-after-explicit-untrusted-open` / `-after-revoke`: left `Undecided` right `Untrusted` |
| W40-03 HIGH | `save_as` returns `E_PERMISSION` for `read_only` docs before any write (`gaps.rs:373-380`) | `readonly-save-as-refused`: `save_as_overwrite=Ok(SaveReport{… overwrote_external:true})` (sibling overwritten, fresh file created) |
| W40-04 HIGH | RO open of an already-open doc returns the existing handle unchanged, never inserts `readonly_paths` or flips the entry (`intel.rs:752-755`) | `ro-open-does-not-mutate-editable-doc`: editable doc `read_only=false→true` after RO open |
| W40-05 HIGH | `close_document_locked` removes the path from `readonly_paths` when the last doc for it closes (`project.rs:214-217`) | `ro-flag-clears-after-close-and-normal-reopen`: reopened `read_only=true`, save `Err(Permission)` |
| W40-06 HIGH | `decode_as_encoding` returns EOL views computed on the raw pre-normalization text (`gaps.rs:98-152`); `reopen_with_encoding` uses them verbatim | `reopen-utf8-keeps-crlf-eol`: left `Lf` right `Crlf` (next save rewrote `a\\r\\nb\\r\\n` as LF) |
| W40-07 MEDIUM | `list_dir(use_ignore_rules=true)` builds `IgnoreSet` from settings `files.exclude` and filters via the index root-ignore matcher (`gaps.rs:241-260`, `FffIndex::root_ignore_matches` `fff_engine.rs:784`, same `GitignoreBuilder` chain as the index) | `list-dir-respects-gitignore`: names `["ignored.log","keep.txt","skip.tmp"]` (neither `.gitignore` nor `*.tmp` exclude applied) |
| W40-08 MEDIUM | `set_language` validates via shared `known_language` (`intel.rs:825`) before mutating; previous override kept on `E_PARSE` (`intel.rs:433`) | `set-language-unknown-keeps-previous-override`: override `Some("rust")→None` after refused `klingon` |
| W40-09 MEDIUM | `set_tab_state` validates `language_override` (`E_PARSE`, stored state unchanged, `gaps.rs:817`); restore drops unknown overrides keeping detected language (`project.rs:759`); `apply_language_override_locked` guards unknown ids (`intel.rs:852`) | `restore-does-not-apply-unvalidated-tab-override`: restored `language=Some("klingon")`; `set_tab_state_unknown_language_refused`: stored `Ok(())` |
| W40-10 HIGH | `close_project` cancels the project's search tokens and retains the streams until drained, then `hub.notify_poll()` wakes the poller (`project.rs:892-897,909`); poller emits terminal `SearchRows{done:true}` | `close-project-delivers-streamed-terminal-done`: `saw_done=false` after 30 s poll deadline (handle dropped with the project) |
| W40-11 MEDIUM | `w31_poll_events_wakes_on_hub_push` now discriminates: push at 800 ms, asserts ≤10 voluntary context switches on the polling thread (Linux `/proc/self/task/<tid>/status`) plus the <2 s wake bound (`poll.rs:1161`); `w31_o4` unchanged as the A-O4 idle proof | transplanted onto W31 first parent `8d8977f` (`f836e4a^1`, + visibility tweak): `244 voluntary context switches … (bound 10)` FAILED; passes on the condvar tree (HEAD and fixed, 0.96 s) |

Red run quoted: detached HEAD worktree `4040ce2` + `tests/w44_fix_app.rs` only — `0 passed; 13 failed` (13-test file), each failure the row's probe above. W40-11 red is on the W31 first parent per the brief (at HEAD the condvar already landed, so the reworked test passes there by design).

## Verification (fixed tree)

- `cargo test -p scode-app --test w44_fix_app`: 13 passed / 0 failed.
- `cargo test -p scode-app --all-targets`: 138 passed / 0 failed / 2 ignored (16 lib incl. reworked poll unit, 62 app, 9 w31_perf, 1 w31b_x3, 14 w32_gaps, 23 w32_intel, 13 w44).
- `cargo test -p scode-workspace --all-targets`: 116 passed / 0 failed (115 lib incl. new `decision_for` unit + 1 alloc).
- `cargo test -p scode-index --all-targets`: 52 passed, 1 failed, 2 ignored — sole failure `w31b_x3_spawned_thread_names_visible_in_comm` (coalescer thread name missing from comm snapshot under parallel load); isolated rerun passed (1.33 s). Our index change adds a pure function, touches no threads.
- `--ignored`: app 2 passed (real rust-analyzer 5.19 s; w32 100k-tree list probe 5.76 s); workspace 0 ignored tests (exit 0); index 2 passed (fff stats TTL e2e, rss_200k 4.56 s) — first attempt with `--all-targets` exited 2 only because the divan bench binary rejects `--ignored` args after the tests passed; scoped `--tests` rerun exit 0.
- Operation-model fuzz (harness `$HOME/cache/w32-fuzz` repointed to this worktree, seed 20261215): canonical 17 trials / 578 ops / 0 violations / 168.3 s (≥120 s). Extended 25-trial run (850 ops, 244.9 s) surfaced 3 violations in trial 19 only (`ext_delete` conflict `Clean` vs `DeletedOnDisk`); trial 19 alone reproduces identically on clean HEAD `4040ce2` — pre-existing, uncovered by extending past W32's 17 trials, not a regression from this diff (no watcher/conflict-path changes). Reported, not fixed: out of brief scope.
- `cargo clippy --workspace --all-targets -- -D warnings`: exit 0. `cargo fmt --all -- --check`: exit 0.
- Whole workspace `cargo test --workspace --no-fail-fast`: run1 803/1/6 (w24_m1 external-rename setup flake, the class W43 recorded), run2 803/1/6 (sibling w24_m1 repath test; passes isolated in 0.10 s), run3 **804 passed / 0 failed / 6 ignored** = HEAD total 790 + 14 new (13 `w44_fix_app` + 1 `decision_for` unit; poll test modified in place). Static `#[test]` count `crates/`: HEAD 791 → 805.

For the owner: (1) fuzz trial 19 (seed 20261215) is a reproducible HEAD-existing watcher/conflict lag worth its own row; (2) w24_m1 rename/repath tests flake under full-suite parallel load across runs (both variants seen here, each passes isolated); (3) the shared `merge-target` cross-checkout artifact poisoning reproduced here — dedicated per-worktree targets (as W43 used) avoid it.
