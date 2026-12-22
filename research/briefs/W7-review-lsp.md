# Brief W7-review — independent audit of the merged core crates: lsp

Repository: `/home/thragg/nsh/scode` worktree `/home/thragg/nsh/scode-wt-w6-rev-lsp` (branch `opt/w6-rev-lsp`, off `feat/root-core` HEAD b8ecfa1).
Scope: **READ-ONLY on code.** Write ONLY `research/notes/W7-review-lsp.md`. Scratch crates under `$HOME/cache/w7-lsp` (never `/tmp`); delete them afterwards. Do NOT commit code; commit only the report on your worktree branch.

## Environment
- `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`; `export CARGO_TARGET_DIR=$HOME/cache/w7-lsp-target`; `export TMPDIR=$HOME/cache/tmp`.
- Skills: /home/thragg/nsh/scode/references/hmziqrs-ai/coding/test-quality-audit/SKILL.md, /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-fast-path-equivalence/SKILL.md, /home/thragg/nsh/scode/references/hmziqrs-ai/languages/rust/rust-ownership-reuse/SKILL.md.

## Your crates: `crates/scode-lsp` (report `research/notes/W5-lsp.md`, brief `W5-lsp.md`; PRD 060, ADR-0004, `specs/tla/LspSync.tla`; security in PRD 110).

## Read first
The workers' reports for your crates (`research/notes/W5-*.md` named above), the briefs (`research/briefs/W5-*.md`), the PRD chapters and ADRs those briefs cite, the TLA specs they claim traceability to (`specs/tla/*.tla`), and every source file of the crates. The standard to meet is `research/notes/W3-review.md` (verified-against-code, `file:line`, severity, concrete fix, measured prototypes).

## Tasks
1. **Claims audit**: for every claim in the worker's report ("no panic on public input", "exact 090 §2 signatures", "invariants checked", "no `unwrap` outside tests", dependency direction, budget numbers), verify it in the code with `file:line` or a command you ran. Table: claim -> VERIFIED / PARTIAL / FALSE.
2. **Correctness**: panics reachable from public input (indexing, `unwrap`, `expect`, arithmetic overflow at boundaries), error-path behaviour, state-machine traceability to the TLA+ actions and invariants (name the exact Rust lines), race conditions in anything threaded (index walker, watcher, lsp reader/writer, pool shutdown), resource leaks (threads, file handles, temp files, LMDB envs), TOCTOU on paths, canonicalisation/symlink handling, and the "no shell / env minus secrets / untrusted -> zero spawn" security claims. Run `cargo test -p <crate> -- --nocapture` and `cargo clippy -p <crate> --all-targets -- -D warnings`; run `#[ignore]` tests too.
3. **Differential / property fuzz** in a scratch crate (>= 5 minutes): (a) random LSP frames at the `CappedLspReader`: Content-Length mismatch, non-UTF-8 bodies, 70 MiB claims, split headers, stdio preamble garbage, half-closed pipes: no panic, bounded memory (counting allocator), correct resync; (b) random JSON-RPC bodies (wrong types, huge numbers, negative positions, unknown methods, duplicate ids, responses without requests, notifications after shutdown) through the message router: no panic, every wire integer checked; (c) random didChange sequences with multi-byte UTF-16 edits vs a reference model of the server-side text (the mirror text after applying the sent events must equal the client text). Use the mock server from `tests/common`.
4. **Performance audit**: re-run each crate's Divan benches; list ranked optimizations with a scratch-prototype measurement where cheap (label estimates), and name the bench that proves each. Pay special attention to: the reader/writer task model (async tasks on pipes) vs the ADR's 'blocking reads on dedicated threads': measure per-message overhead and whether a dedicated thread is justified; `diagnostics_batch_5k` 4.7 ms (serde_json decode dominated?); debounce is pull-based (no timers) — quantify the latency cost of the polling interval vs a timer wheel; ReqQueue admission (bounded 512) under the 10k leak test: contention on the single writer; real rust-analyzer 1.5 s to first diagnostics: how much is spawn vs initialize vs didOpen->publish.
5. **Merge-interaction check**: the crates were written in parallel; check every cross-crate assumption (e.g. `scode-lsp`'s use of `scode_doc::coords` and `scode_proto::{TextEdit, DocDelta, Revision, RequestId}`; `scode-workspace`'s `FsEvent` shape vs `scode-index`'s `IndexEvent`; `scode-languages` consuming `scode_syntax::PackSpec`) and that the whole workspace still passes (`cargo test --workspace --no-fail-fast`).

## Report (<= 90 lines) `research/notes/W7-review-lsp.md`
Verdict PASS / CHANGES NEEDED; claims table; findings by severity with `file:line` + concrete fix; fuzz result; bench table; ranked optimizations; reviewer notes for the owner (spec deviations, ADR amendments needed).
Commit only the report on your branch: `git add research/notes/W7-review-lsp.md && git commit -m "docs(review): W7 audit of lsp"`. Then `hc send t5g 'w7-review-lsp: DONE <verdict> <counts: critical/high/medium/low>'`.
Do NOT start subagents.
