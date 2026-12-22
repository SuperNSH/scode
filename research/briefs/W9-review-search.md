# Brief W9-review — first audit of scode-search

Worktree: `/home/thragg/nsh/scode-wt-w9-search` (branch `opt/w9-search`, off `feat/root-core` HEAD which includes the W8 fixes).
Scope: **READ-ONLY on code.** Write ONLY `research/notes/W9-review-search.md`. Scratch under `$HOME/cache/w9-search` (never `/tmp`); delete afterwards. Commit only the report on your branch.

## Environment
- `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`; `export CARGO_TARGET_DIR=$HOME/cache/w9-search-target`; `export TMPDIR=$HOME/cache/tmp`.
- Skills: /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-audit/SKILL.md, /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-fast-path-equivalence/SKILL.md.

## Your assignment: `crates/scode-search` (+ `specs/tla/SearchCancel.tla`); it consumes `scode-index`, `scode-syntax`, `scode-doc`.

## Standard
The bar is `research/notes/W3-review.md` and the W7 reviews: every claim verified against code with `file:line`, every finding with a reproducer (probe or fuzz counts), a concrete fix, and severity. Run `cargo test -p <crates> --no-fail-fast` (+ `--ignored` where present) and `cargo clippy -p <crates> --all-targets -- -D warnings`; re-run the crates' Divan benches; run `cargo test --workspace --no-fail-fast`.

## Tasks
1. **First independent audit of `crates/scode-search`** (never reviewed). Read `research/notes/W6-search.md`, `research/briefs/W6-search.md`, PRD 090 §5, 050 §6, 010 F-03/F-60/F-62, 100 §2/§4 item 8, 120 §3-§4, `specs/tla/SearchCancel.tla` + cfg + README rows.
2. **Claims audit** of the W6 report against the code (`file:line` / commands): budgets, "0 emissions after cancel", "workers joined within 200 ms", rg parity, dependency direction, TLA traceability (do the Rust `CancelToken` generation checks mirror `DropStale`/`NoEmitAfterCancel`? Is the 112-state spec meaningful or vacuous? mutation-check one more invariant, e.g. `QueueBounded`, in a copy under `$HOME/cache`).
3. **Correctness**: the ordered worker pool (`pool.rs`) — deadlock-freedom under sink panics/cancel/file errors, window accounting, join guarantees; `CancelToken` generation semantics under concurrent cancels; walker + index-supplied path enumeration (partial fff index, `limit == 0`), override precedence (include vs exclude, last-match), binary/NUL skip correctness, symlink policy, UTF-16 range mapping on non-UTF-8 files (lenient fallback — is it safe?), regex span second-compile consistency with grep-regex's decision (can they disagree? construct a case), ast-grep `RuleSpec` -> matcher composition (inside/has/not/all/any/constraints/fix) vs the YAML rule semantics in PRD 050 §6, fuel budget enforcement, `fix_preview`/`ApplyPlan` correctness vs `diff_strs`.
4. **Differential fuzz** (scratch, >= 5 min): random files/queries (literal, case variants, whole-word, regex, globs; unicode; CRLF; binary bytes) comparing match line sets against `rg --json` (exact equality per query); random structural patterns/rules on the fixture vs expected counts; random cancel timings vs a no-cancel run (every emitted result must be a prefix of the no-cancel emission order; zero emissions after ack).
5. **Benches**: re-run `cargo bench -p scode-search`; the 100k first-results fixture is admittedly easy — add (in scratch) a worst-case first-results measurement (needle only in the last-walked dir) and report it against the 1.5 s budget; palette 10k; cancel latency mid-scan on a 5 MB file (not the skipped 100 MB one).
6. **Whole workspace**: `cargo test --workspace --no-fail-fast` green (440 at this HEAD).

## Report (<= 80 lines) `research/notes/W9-review-search.md`
Verdict PASS / CHANGES NEEDED (PASS means: no critical/high/medium findings; lows listed); claims table for anything you re-verified; findings by severity with `file:line` + reproducer + fix; fuzz numbers; bench table; ranked remaining optimizations (measured prototypes where cheap; estimates labelled); owner notes.
Commit only the report: `git add research/notes/W9-review-search.md && git commit -m "docs(review): W9 search"`. Then `hc send t5g 'w9-search: DONE <verdict> <critical/high/medium/low counts>'`.
Do NOT start subagents.
