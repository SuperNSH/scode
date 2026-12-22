# Brief W9-review — re-check scode-workspace + scode-index after the W8 fix wave

Worktree: `/home/thragg/nsh/scode-wt-w9-ws-index` (branch `opt/w9-ws-index`, off `feat/root-core` HEAD which includes the W8 fixes).
Scope: **READ-ONLY on code.** Write ONLY `research/notes/W9-review-ws-index.md`. Scratch under `$HOME/cache/w9-ws-index` (never `/tmp`); delete afterwards. Commit only the report on your branch.

## Environment
- `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`; `export CARGO_TARGET_DIR=$HOME/cache/w9-ws-index-target`; `export TMPDIR=$HOME/cache/tmp`.
- Skills: /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-audit/SKILL.md, /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-fast-path-equivalence/SKILL.md.

## Your assignment: `crates/scode-workspace` + `crates/scode-index` (reports: `research/notes/W7-review-ws-index.md`, `research/notes/W8-fix-ws-index.md`); PRD 090, ADR-0008/0010, `specs/tla/SaveWatch.tla`.

## Standard
The bar is `research/notes/W3-review.md` and the W7 reviews: every claim verified against code with `file:line`, every finding with a reproducer (probe or fuzz counts), a concrete fix, and severity. Run `cargo test -p <crates> --no-fail-fast` (+ `--ignored` where present) and `cargo clippy -p <crates> --all-targets -- -D warnings`; re-run the crates' Divan benches; run `cargo test --workspace --no-fail-fast`.

## Tasks
1. **Fix verification**: for every finding in `research/notes/W7-review-ws-index.md` marked CLOSED in `research/notes/W8-fix-ws-index.md`, verify the fix in the merged code (`file:line`), confirm its regression test exists and is meaningful (not tautological), and that the fix did not introduce a new bug. Table: finding -> VERIFIED / WEAK / REGRESSED.
2. **Fresh-eyes on the NEW code** the fix wave introduced (Drop impls, timers, lazy spawn, peek/commit splits, caches, OS watcher, tombstone coalescer, scored encoding, canonicalisation helpers): panics on public input, races and deadlocks (run the suites 5x with `--test-threads=32`), resource leaks (threads/tasks/file handles/temp files/LMDB envs), TOCTOU, error-path behaviour, API changes documented.
3. **Differential fuzz** (scratch crate, >= 5 min total) focused on the fixed paths: encoding round-trips incl. no-BOM CJK/emoji UTF-16 and short Latin-1 (H2 class), SaveWatch incl. reload-when-clean and save-while-deleted (M7), trust revoke through symlinks before target exists (H1), watcher coalesce adversarial bursts (H3: 10k create+delete must stay < 16 ms), OS-watcher IgnoreIndex (H4: subscribe time, idle CPU over 10 s, event delivery after rename/delete), fff cap monitor, JSONC and index queries (W7 phases that were clean). Report case counts and failures per category; the categories that failed in W7 must be 0.
4. **Benches**: re-run the crates' Divan benches and compare with the W8 before/after table; flag regressions > 20%.
5. **Whole workspace**: `cargo test --workspace --no-fail-fast` must be green (440 tests at this HEAD).

## Report (<= 80 lines) `research/notes/W9-review-ws-index.md`
Verdict PASS / CHANGES NEEDED (PASS means: no critical/high/medium findings; lows listed); claims table for anything you re-verified; findings by severity with `file:line` + reproducer + fix; fuzz numbers; bench table; ranked remaining optimizations (measured prototypes where cheap; estimates labelled); owner notes.
Commit only the report: `git add research/notes/W9-review-ws-index.md && git commit -m "docs(review): W9 ws-index"`. Then `hc send t5g 'w9-ws-index: DONE <verdict> <critical/high/medium/low counts>'`.
Do NOT start subagents.
