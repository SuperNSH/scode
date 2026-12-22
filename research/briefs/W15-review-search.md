# Brief W15-review — re-check scode-search after the W14 fix wave

Worktree: `/home/thragg/nsh/scode-wt-w11-search` (branch `opt/w11-search`, off `feat/root-core` HEAD which includes the W14 fixes).
Scope: **READ-ONLY on code.** Write ONLY `research/notes/W15-review-search.md`. Scratch under `$HOME/cache/w11-search` (never `/tmp`); delete afterwards. Commit only the report on your branch.

## Environment
- `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`; `export CARGO_TARGET_DIR=$HOME/cache/w11-search-target`; `export TMPDIR=$HOME/cache/tmp`.
- Skills: /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-audit/SKILL.md, /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-fast-path-equivalence/SKILL.md.

## Your assignment: `crates/scode-search` + `specs/tla/SearchCancel.tla` (reports: `research/notes/W13-review-search.md`, `research/notes/W14-fix-search.md`); PRD 090 §5, 050 §6, 100 §2, 120 §3.

## Standard
The bar is `research/notes/W3-review.md` and the W7 reviews: every claim verified against code with `file:line`, every finding with a reproducer (probe or fuzz counts), a concrete fix, and severity. Run `cargo test -p <crates> --no-fail-fast` (+ `--ignored` where present) and `cargo clippy -p <crates> --all-targets -- -D warnings`; re-run the crates' Divan benches; run `cargo test --workspace --no-fail-fast`.

## Tasks
1. **Fix verification**: for every finding in the W13 review (`research/notes/W13-review-__ID__.md`) marked CLOSED or PARTIAL in the W14 fix report (`research/notes/W14-fix-__ID__.md`), verify the fix in the merged code (`file:line`), confirm its regression test exists and is meaningful (not tautological), and that the fix did not introduce a new bug. Table: finding -> VERIFIED / WEAK / REGRESSED. DEFERRED items: judge whether the deferral reason holds.
2. **Fresh-eyes on the NEW code** the W14 fix wave introduced: panics on public input, races and deadlocks (run the suites 5x with `--test-threads=32`), resource leaks (threads/tasks/file handles/temp files/LMDB envs), TOCTOU, error-path behaviour, API changes documented, spec/code consistency for any TLA+ changes.
3. **Differential fuzz** (scratch crate, >= 5 min total) focused on the fixed paths: rg differential on line sets AND first-submatch spans (literal incl. regex metacharacters, smart-case, whole-word literal+regex, CRLF, unicode; workers 1/2/4), cancel timing vs a no-cancel baseline (prefix property; sink-panic thread join), max_results caps incl. 0 and dense files, symlink/hidden policy across walker/index/structural, ast-grep rules (stopBy neighbor/end, field, regex alias, unknown fields, fuel on relational scans), palette unicode, TLC mutation checks on all four invariants. Report case counts and failures per category; every category that failed in W13 must be 0.
4. **Benches**: re-run the crates' Divan benches and compare with the W14 before/after table; flag regressions > 20%.
5. **Whole workspace**: `cargo test --workspace --no-fail-fast` must be green (581+ tests at this HEAD); TLC all five specs green (`TLA2TOOLS_JAR=/home/thragg/nsh/scode/specs/tla/tla2tools.jar ./run.sh` from `specs/tla`).

## Report (<= 80 lines) `research/notes/W15-review-search.md`
Verdict PASS / CHANGES NEEDED (PASS means: no critical/high/medium findings; lows listed); claims table for anything you re-verified; findings by severity with `file:line` + reproducer + fix; fuzz numbers; bench table; ranked remaining optimizations (measured prototypes where cheap; estimates labelled); owner notes.
Commit only the report: `git add research/notes/W15-review-search.md && git commit -m "docs(review): W15 search"`. Then `hc send t5g 'w11-search: DONE <verdict> <critical/high/medium/low counts>'`.
Do NOT start subagents.
