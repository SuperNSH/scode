# Brief W9-review — __TITLE__

Worktree: `/home/thragg/nsh/scode-wt-w9-__ID__` (branch `opt/w9-__ID__`, off `feat/root-core` HEAD which includes the W8 fixes).
Scope: **READ-ONLY on code.** Write ONLY `research/notes/W9-review-__ID__.md`. Scratch under `$HOME/cache/w9-__ID__` (never `/tmp`); delete afterwards. Commit only the report on your branch.

## Environment
- `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`; `export CARGO_TARGET_DIR=$HOME/cache/w9-__ID__-target`; `export TMPDIR=$HOME/cache/tmp`.
- Skills: /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-audit/SKILL.md, /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-fast-path-equivalence/SKILL.md.

## Your assignment: __SCOPE__

## Standard
The bar is `research/notes/W3-review.md` and the W7 reviews: every claim verified against code with `file:line`, every finding with a reproducer (probe or fuzz counts), a concrete fix, and severity. Run `cargo test -p <crates> --no-fail-fast` (+ `--ignored` where present) and `cargo clippy -p <crates> --all-targets -- -D warnings`; re-run the crates' Divan benches; run `cargo test --workspace --no-fail-fast`.

## Tasks
__TASKS__

## Report (<= 80 lines) `research/notes/W9-review-__ID__.md`
Verdict PASS / CHANGES NEEDED (PASS means: no critical/high/medium findings; lows listed); claims table for anything you re-verified; findings by severity with `file:line` + reproducer + fix; fuzz numbers; bench table; ranked remaining optimizations (measured prototypes where cheap; estimates labelled); owner notes.
Commit only the report: `git add research/notes/W9-review-__ID__.md && git commit -m "docs(review): W9 __ID__"`. Then `hc send t5g 'w9-__ID__: DONE <verdict> <critical/high/medium/low counts>'`.
Do NOT start subagents.
