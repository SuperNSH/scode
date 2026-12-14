# Brief W9-review — re-check scode-syntax + scode-languages after the W8 fix wave

Worktree: `/home/thragg/nsh/scode-wt-w9-syntax` (branch `opt/w9-syntax`, off `feat/root-core` HEAD which includes the W8 fixes).
Scope: **READ-ONLY on code.** Write ONLY `research/notes/W9-review-syntax.md`. Scratch under `$HOME/cache/w9-syntax` (never `/tmp`); delete afterwards. Commit only the report on your branch.

## Environment
- `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`; `export CARGO_TARGET_DIR=$HOME/cache/w9-syntax-target`; `export TMPDIR=$HOME/cache/tmp`.
- Skills: /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-audit/SKILL.md, /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-fast-path-equivalence/SKILL.md.

## Your assignment: `crates/scode-syntax` + `crates/scode-languages` (reports: `research/notes/W7-review-syntax.md`, `research/notes/W8-fix-syntax.md`); PRD 050, ADR-0007/0011.

## Standard
The bar is `research/notes/W3-review.md` and the W7 reviews: every claim verified against code with `file:line`, every finding with a reproducer (probe or fuzz counts), a concrete fix, and severity. Run `cargo test -p <crates> --no-fail-fast` (+ `--ignored` where present) and `cargo clippy -p <crates> --all-targets -- -D warnings`; re-run the crates' Divan benches; run `cargo test --workspace --no-fail-fast`.

## Tasks
1. **Fix verification**: for every finding in `research/notes/W7-review-syntax.md` marked CLOSED in `research/notes/W8-fix-syntax.md`, verify the fix in the merged code (`file:line`), confirm its regression test exists and is meaningful (not tautological), and that the fix did not introduce a new bug. Table: finding -> VERIFIED / WEAK / REGRESSED.
2. **Fresh-eyes on the NEW code** the fix wave introduced (Drop impls, timers, lazy spawn, peek/commit splits, caches, OS watcher, tombstone coalescer, scored encoding, canonicalisation helpers): panics on public input, races and deadlocks (run the suites 5x with `--test-threads=32`), resource leaks (threads/tasks/file handles/temp files/LMDB envs), TOCTOU, error-path behaviour, API changes documented.
3. **Differential fuzz** (scratch crate, >= 5 min total) focused on the fixed paths: multi-call edited() at evolving EOF then reparse (H1 class), reparse with mismatched text (M2), highlight budgets on pathological first lines (H2: assert per-call wall time <= 25 ms in release), engine cache incomplete-then-generous (H3), brackets_at on incomplete code with MISSING nodes (M1), slice concatenation equality, ERROR-tree reparse guard (X1). Report case counts and failures per category; the categories that failed in W7 must be 0.
4. **Benches**: re-run the crates' Divan benches and compare with the W8 before/after table; flag regressions > 20%.
5. **Whole workspace**: `cargo test --workspace --no-fail-fast` must be green (440 tests at this HEAD).

## Report (<= 80 lines) `research/notes/W9-review-syntax.md`
Verdict PASS / CHANGES NEEDED (PASS means: no critical/high/medium findings; lows listed); claims table for anything you re-verified; findings by severity with `file:line` + reproducer + fix; fuzz numbers; bench table; ranked remaining optimizations (measured prototypes where cheap; estimates labelled); owner notes.
Commit only the report: `git add research/notes/W9-review-syntax.md && git commit -m "docs(review): W9 syntax"`. Then `hc send t5g 'w9-syntax: DONE <verdict> <critical/high/medium/low counts>'`.
Do NOT start subagents.
