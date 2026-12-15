# Brief W15-review — re-check scode-workspace + scode-index after the W14 fix wave

Worktree: `/home/thragg/nsh/scode-wt-w11-ws-index` (branch `opt/w11-ws-index`, off `feat/root-core` HEAD which includes the W14 fixes).
Scope: **READ-ONLY on code.** Write ONLY `research/notes/W15-review-ws-index.md`. Scratch under `$HOME/cache/w11-ws-index` (never `/tmp`); delete afterwards. Commit only the report on your branch.

## Environment
- `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`; `export CARGO_TARGET_DIR=$HOME/cache/w11-ws-index-target`; `export TMPDIR=$HOME/cache/tmp`.
- Skills: /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-audit/SKILL.md, /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-fast-path-equivalence/SKILL.md.

## Your assignment: `crates/scode-workspace` + `crates/scode-index` (reports: `research/notes/W13-review-ws-index.md`, `research/notes/W14-fix-ws-index.md`); PRD 090, ADR-0008/0010, `specs/tla/SaveWatch.tla`.

## Standard
The bar is `research/notes/W3-review.md` and the W7 reviews: every claim verified against code with `file:line`, every finding with a reproducer (probe or fuzz counts), a concrete fix, and severity. Run `cargo test -p <crates> --no-fail-fast` (+ `--ignored` where present) and `cargo clippy -p <crates> --all-targets -- -D warnings`; re-run the crates' Divan benches; run `cargo test --workspace --no-fail-fast`.

## Tasks
1. **Fix verification**: for every finding in the W13 review (`research/notes/W13-review-__ID__.md`) marked CLOSED or PARTIAL in the W14 fix report (`research/notes/W14-fix-__ID__.md`), verify the fix in the merged code (`file:line`), confirm its regression test exists and is meaningful (not tautological), and that the fix did not introduce a new bug. Table: finding -> VERIFIED / WEAK / REGRESSED. DEFERRED items: judge whether the deferral reason holds.
2. **Fresh-eyes on the NEW code** the W14 fix wave introduced: panics on public input, races and deadlocks (run the suites 5x with `--test-threads=32`), resource leaks (threads/tasks/file handles/temp files/LMDB envs), TOCTOU, error-path behaviour, API changes documented, spec/code consistency for any TLA+ changes.
3. **Differential fuzz** (scratch crate, >= 5 min total) focused on the fixed paths: encoding round-trips (no-BOM UTF-16 CJK/emoji/mixed incl. short 8-16 chars, Latin-1, SJIS-like byte streams, UTF-16 with BOM; round-trip and detection exactness), SaveWatch incl. clean-deleted consent and reload-when-clean (vs a literal TLA+Deleted oracle), both coalescers on adversarial bursts (10k create+delete < 16 ms; rename chains; Created-at-source) vs an FS simulation, trust via unborn/retargeted symlinks, OS-watcher IgnoreIndex delivery, fff cap delegation + engine id, JSONC and index queries. Report case counts and failures per category; every category that failed in W13 must be 0.
4. **Benches**: re-run the crates' Divan benches and compare with the W14 before/after table; flag regressions > 20%.
5. **Whole workspace**: `cargo test --workspace --no-fail-fast` must be green (581+ tests at this HEAD); TLC all five specs green (`TLA2TOOLS_JAR=/home/thragg/nsh/scode/specs/tla/tla2tools.jar ./run.sh` from `specs/tla`).

## Report (<= 80 lines) `research/notes/W15-review-ws-index.md`
Verdict PASS / CHANGES NEEDED (PASS means: no critical/high/medium findings; lows listed); claims table for anything you re-verified; findings by severity with `file:line` + reproducer + fix; fuzz numbers; bench table; ranked remaining optimizations (measured prototypes where cheap; estimates labelled); owner notes.
Commit only the report: `git add research/notes/W15-review-ws-index.md && git commit -m "docs(review): W15 ws-index"`. Then `hc send t5g 'w11-ws-index: DONE <verdict> <critical/high/medium/low counts>'`.
Do NOT start subagents.
