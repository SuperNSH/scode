# Brief W10-fix — close the W9 review findings for search

Worktree: `/home/thragg/nsh/scode-wt-w8-fix-search` (branch `opt/w10-fix-search`, off `feat/root-core` 7be8f52 which contains all three W9 reviews).
Scope: ``crates/scode-search/**` and `specs/tla/SearchCancel.tla` + `.cfg` + its README rows (L3 spec hygiene: make `InflightBounded` meaningful or drop the claim; resolve `Start` vs the single-use token; re-run TLC and the mutation checks)` (+ report `research/notes/W10-fix-search.md`). You MAY edit the crates named in scope only; never root `Cargo.toml`, other crates, `docs/`, `specs/` (except where the review names a spec change — then only that file), `references/`, or git state other than the one commit below.

## Environment
- `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`; `export CARGO_TARGET_DIR=$HOME/cache/w10-search-target`; `export TMPDIR=$HOME/cache/tmp` (never `/tmp`); scratch under `$HOME/cache/w10-search` (delete after).
- Skills: /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-guardrails/SKILL.md, /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-fast-path-equivalence/SKILL.md, /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-ownership-reuse/SKILL.md.

## The review is the brief
Read `research/notes/W9-review-search.md` in full (and `W10-fix` cross-references it cites). Every finding has a `file:line` and a fix sketch. Rules:
1. **Every CRITICAL, HIGH and MEDIUM finding must be CLOSED** with (a) the fix and (b) a committed regression test **that fails on the pre-fix code** — prove it: run the new test against the pre-fix source once (e.g. `git stash` your src changes, keep the test, run, confirm FAIL, restore) and record the failing assertion text in the report. (For the lsp C1 this means the multi-edit text-oracle proptest the reviewer described; for syntax H1 the multi-call `edited()`-at-EOF case; for ws-index H1 the symlink-revoke-before-create probe; for H2 the no-BOM CJK UTF-16 and short Latin-1 cases; and so on, per the review.)
2. **LOW findings**: close them when the fix is small and risk-free; otherwise mark DEFERRED with a one-line reason. Dead-code/doc mismatches (e.g. lib.rs comments pointing at the wrong note) are cheap — close them.
3. **Optimizations**: implement the W9 review's ranked items 1-3 for your crates where they have a measured or reproduced gain (syntax: node-visit caps for highlight/folds/brackets, expanding-window bracket collection; lsp: `snapshot_shared` in code_action, drain instead of clone in flush, capture rev before building params; ws-index: byte-statistics encoding discriminator, port the tombstone Coalescer to scode-index, merge the M4 pre-count into the supplement walk; search: cap-aware worker stop + monotonic UTF-16 cursor, spans from grep submatches, candidate prefilter for the index path). Re-measure the crates' Divan benches before/after and report both; flag anything > 20%.
4. **Re-run the reviewer's fuzz** against the fixed code (scratch crate is fine, >= 3 minutes per phase that found failures): the categories that failed must now report 0 failures; include the numbers.
5. Public API changes are allowed only when the finding requires them (e.g. `execute_plan` re-validation, `folds(range)`, `Drop` impls); keep them minimal and documented. Keep `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]`, no new panics, dependency direction unchanged (paste the `cargo tree` grep).
6. Deviations from the PRD/TLA that the reviewer flagged for the owner (e.g. SaveWatch `Reload` guard, 060 §5 debounce semantics, ADR-0004/0008/0010 amendments): do NOT change `docs/` or `specs/` yourself unless the finding says the Rust must match the spec (then make the Rust match). Write the exact proposed amendment text in your report under "For the owner".

## Verify (all must pass)
```sh
cargo fmt -p <crates> && cargo fmt -p <crates> -- --check
cargo test -p <crates>            # + --ignored for the real-server / rss tests where present
cargo clippy -p <crates> --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc -p <crates> --no-deps
cargo bench -p <crates>            # before/after table in the report
cargo test --workspace --no-fail-fast
```

## Deliver
1. `research/notes/W10-fix-search.md` (<= 80 lines): a table `# | severity | CLOSED/PARTIAL/DEFERRED | fix (file:line) | regression test (name + the failing assertion seen on pre-fix code)` for every finding; optimization before/after table; fuzz re-run numbers; "For the owner" amendment texts; anything you disagreed with and why.
2. Commit on your branch (DO NOT push): `git add <scope paths> research/notes/W10-fix-search.md && git commit -m "fix(<crates>): close W9 review findings (<counts>); <top optimization>"`.
3. `hc send t5g 'w8-fix-search: DONE <closed/partial/deferred counts; key before->after numbers>'` (or `w8-fix-search: BLOCKED <reason>`).
Do NOT start subagents.
