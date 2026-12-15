# Brief W22-review — first audit of scode-app (the UI binding surface)

Worktree: `/home/thragg/nsh/scode-wt-w14-app` (branch `opt/w14-app`, off `feat/root-core` HEAD which includes the W21 app fixes).
Scope: **READ-ONLY on code.** Write ONLY `research/notes/W22-review-app.md`. Scratch under `$HOME/cache/w14-app` (never `/tmp`); delete afterwards. Commit only the report on your branch.

## Environment
- `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`; `export CARGO_TARGET_DIR=$HOME/cache/w14-app-target`; `export TMPDIR=$HOME/cache/tmp`.
- Skills: /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-audit/SKILL.md, /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-fast-path-equivalence/SKILL.md.

## Your assignment: `crates/scode-app` (+ the enabling edits it made in `crates/scode-lsp` and `crates/scode-workspace`: mock_server feature, file-op wrappers, `ops::delete_folder`)

## Standard
The bar is `research/notes/W3-review.md` and the W7 reviews: every claim verified against code with `file:line`, every finding with a reproducer (probe or fuzz counts), a concrete fix, and severity. Run `cargo test -p <crates> --no-fail-fast` (+ `--ignored` where present) and `cargo clippy -p <crates> --all-targets -- -D warnings`; re-run the crates' Divan benches; run `cargo test --workspace --no-fail-fast`.

## Tasks
1. **Re-check of `crates/scode-app` after the W21 fix wave**: for every finding in `research/notes/W20-review-app.md` marked CLOSED or PARTIAL in `research/notes/W21-fix-app.md`, verify the fix in the merged code (`file:line`), that its regression test is meaningful, and that it introduced no new bug. Table: finding -> VERIFIED / WEAK / REGRESSED; judge the DEFERRED item.
2. **Fresh eyes on the W21 code** (code-action live-trust/rev gate, parallel watcher-first install, cancel in wait_ready, push-time cancelled/applied stamps, willRename rollback, project-scoped plan ops; and the two scode-workspace watcher fixes: unpaired-rename pairing, debouncer duplicate From/To): races/deadlocks (suites 5x `--test-threads=32`), `DocHandle` staleness after reload/re-path/close, `App` drop with in-flight requests and background installs, event ordering (IndexReady partial then complete; SessionRestored), TOCTOU in reload/rename, error paths surfaced as `Completed(Error)` not `StaleDropped`.
3. **Differential fuzz** (scratch, >= 5 min): the reviewer's operation-sequence fuzz with the naive model (trusted and untrusted projects; revoke during in-flight requests; folder rename/delete with open descendants; reload on deleted/missing files; close_project/delete_project with pending requests) -> 0 violations; stale-result drops; conflict flows with the real watcher.
4. **Benches**: `cargo bench -p scode-app` and the direct 100k open->first-rows measure (>= 10 samples, report p50/p95); flag > 20% regressions vs the W21 table.
5. **Whole workspace**: `cargo test --workspace --no-fail-fast` green (642 at this HEAD); TLC 5/5; clippy/fmt clean.## Report (<= 80 lines) `research/notes/W22-review-app.md`
Verdict PASS / CHANGES NEEDED (PASS means: no critical/high/medium findings; lows listed); claims table for anything you re-verified; findings by severity with `file:line` + reproducer + fix; fuzz numbers; bench table; ranked remaining optimizations (measured prototypes where cheap; estimates labelled); owner notes.
Commit only the report: `git add research/notes/W22-review-app.md && git commit -m "docs(review): W22 app"`. Then `hc send t5g 'w14-app: DONE <verdict> <critical/high/medium/low counts>'`.
Do NOT start subagents.
