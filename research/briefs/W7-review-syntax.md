# Brief W7-review — independent audit of the merged core crates: syntax

Repository: `/home/thragg/nsh/scode` worktree `/home/thragg/nsh/scode-wt-w6-rev-syntax` (branch `opt/w6-rev-syntax`, off `feat/root-core` HEAD b8ecfa1).
Scope: **READ-ONLY on code.** Write ONLY `research/notes/W7-review-syntax.md`. Scratch crates under `$HOME/cache/w7-syntax` (never `/tmp`); delete them afterwards. Do NOT commit code; commit only the report on your worktree branch.

## Environment
- `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`; `export CARGO_TARGET_DIR=$HOME/cache/w7-syntax-target`; `export TMPDIR=$HOME/cache/tmp`.
- Skills: /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-audit/SKILL.md, /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-fast-path-equivalence/SKILL.md, /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-ownership-reuse/SKILL.md.

## Your crates: `crates/scode-syntax` + `crates/scode-languages` (report `research/notes/W5-syntax.md`, brief `research/briefs/W5-syntax.md`; PRD 050, ADR-0007/0011; the NSH highlighter contract in `/home/thragg/nsh/scode/references/nsh/crates/nsh-base/src/editor/highlight.rs`).

## Read first
The workers' reports for your crates (`research/notes/W5-*.md` named above), the briefs (`research/briefs/W5-*.md`), the PRD chapters and ADRs those briefs cite, the TLA specs they claim traceability to (`specs/tla/*.tla`), and every source file of the crates. The standard to meet is `research/notes/W3-review.md` (verified-against-code, `file:line`, severity, concrete fix, measured prototypes).

## Tasks
1. **Claims audit**: for every claim in the worker's report ("no panic on public input", "exact 090 §2 signatures", "invariants checked", "no `unwrap` outside tests", dependency direction, budget numbers), verify it in the code with `file:line` or a command you ran. Table: claim -> VERIFIED / PARTIAL / FALSE.
2. **Correctness**: panics reachable from public input (indexing, `unwrap`, `expect`, arithmetic overflow at boundaries), error-path behaviour, state-machine traceability to the TLA+ actions and invariants (name the exact Rust lines), race conditions in anything threaded (index walker, watcher, lsp reader/writer, pool shutdown), resource leaks (threads, file handles, temp files, LMDB envs), TOCTOU on paths, canonicalisation/symlink handling, and the "no shell / env minus secrets / untrusted -> zero spawn" security claims. Run `cargo test -p <crate> -- --nocapture` and `cargo clippy -p <crate> --all-targets -- -D warnings`; run `#[ignore]` tests too.
3. **Differential / property fuzz** in a scratch crate (>= 5 minutes): random Rust-ish source strings (identifiers, strings with escapes, comments, nested blocks, multi-byte UTF-8, unbalanced delimiters) through `Document::open`/`edited`/`reparse`/`highlight(whole doc, generous budget)`/`folds`/`brackets_at(every byte)`: no panic; after every edit, incremental sexp == fresh-parse sexp; token ranges are on char boundaries, non-overlapping, sorted; slice-concatenation of `highlight` in 1 ms slices equals the whole-document tokens; `edited()` with 10k edits never panics and never parses. Also fuzz the JSON pack the same way.
4. **Performance audit**: re-run each crate's Divan benches; list ranked optimizations with a scratch-prototype measurement where cheap (label estimates), and name the bench that proves each. Pay special attention to: `register_pack` (26 ms vs 5 ms): measure `Query::new` cost for the shipped 94-pattern query vs a first-call-cold vs warm process (is the 1.66 ms '1-pattern' figure a cold grammar-table page-in?); prototype lazy compile of folds/brackets and pruning the ~16 unmappable patterns and report the resulting numbers; `fold_query_1k` headroom (773 us vs 1 ms); `HighlightEngine` cache eviction (global picks the largest per-doc cache) vs true LRU; token allocation per `highlight` call (Vec per slice) vs a reused buffer.
5. **Merge-interaction check**: the crates were written in parallel; check every cross-crate assumption (e.g. `scode-lsp`'s use of `scode_doc::coords` and `scode_proto::{TextEdit, DocDelta, Revision, RequestId}`; `scode-workspace`'s `FsEvent` shape vs `scode-index`'s `IndexEvent`; `scode-languages` consuming `scode_syntax::PackSpec`) and that the whole workspace still passes (`cargo test --workspace --no-fail-fast`).

## Report (<= 90 lines) `research/notes/W7-review-syntax.md`
Verdict PASS / CHANGES NEEDED; claims table; findings by severity with `file:line` + concrete fix; fuzz result; bench table; ranked optimizations; reviewer notes for the owner (spec deviations, ADR amendments needed).
Commit only the report on your branch: `git add research/notes/W7-review-syntax.md && git commit -m "docs(review): W7 audit of syntax"`. Then `hc send t5g 'w7-review-syntax: DONE <verdict> <counts: critical/high/medium/low>'`.
Do NOT start subagents.
