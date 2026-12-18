# W70 — syntax reparse must be O(edit) on error documents (the real typing path)

| | |
|---|---|
| Status | active |
| Owner | w70-syntax agent (orchestrator t5g) |
| Last updated | 2026-12-17 |
| Depends on | `research/probes/w70-syntax-tail` (run it first: `cargo run --release` in that dir, own target dir), `crates/scode-syntax/src/document.rs:976-1060` (`reparse_impl`), the W8/W13 fuzz oracle in the crate's property tests, `research/notes/w13-syntax*.md` (F2), `docs/prd/050-syntax-intel.md` §8 (reparse ≤ 8 ms p95 1k lines), `docs/adr/0002-editor-delta-contract.md` |

## Finding (verified by the orchestrator, `research/probes/w70-syntax-tail`)
`reparse_impl` skips seeding when the old tree has an error (full parse) and redoes a seeded parse fresh when the
result has an error (double parse). Since 93–99 % of single-char inserts leave an error tree, every keystroke in
an error document costs a full parse: **p50 per keystroke 4.8 ms at 1k lines, 56 ms at 10k, 260–713 ms at 50k
(3 MB)**, versus tree-sitter's native incremental O(edit). The harness row `syntax_reparse_1char_1k` hid this
(fresh document per sample, one edit) and its p95 tail *is* this policy.

## Rows
| row | change | red-first / must keep |
|---|---|---|
| **S-I1** | Always seed the incremental parse with the previous tree when there are pending edits (error or not); never run the second fresh parse. The product invariant is the one every tree-sitter editor relies on (Neovim, Helix, Zed): **error-free text ⇒ tree == fresh parse** (exact); error text ⇒ `has_error()` is true, every node's byte range lies within the text, and **all non-ERROR/MISSING nodes outside the changed ranges are identical (kind + byte range) to a fresh parse**. Re-specify the fuzz/property oracle accordingly; keep the W8 minimal replay and the W13 F2 replay as fixtures that must pass the new oracle | red-first: the probe's numbers quoted above; after: p50 per keystroke ≤ 2 ms at 1k lines, ≤ 3 ms at 10k, ≤ 5 ms at 50k (incremental), measured by the probe |
| S-I2 | Property test: 20 000 random multi-edits on Rust/TypeScript/JSON fixtures, compare seeded tree vs fresh under the new oracle; count and report exact-sexp divergences for error text (expected non-zero; document them) | 0 oracle violations |
| S-I3 | `changed_ranges` after an error-state edit: must cover the edited byte and never exceed the text; document that error-recovery reuse can enlarge the ranges | property test |
| S-I4 | `Document::reparse_shared(&mut self, text: Arc<str>)` (and `open_shared`): no full-text creation per revision when the caller already owns the shared handle (`TextSnapshot`/`Arc<str>` from ADR-0013); `reparse(&str)` keeps its signature and shares the same path | alloc test: 0 full-text copies per reparse via `reparse_shared` |
| S-I5 | Harness rows: `syntax_typing_error_doc_1k/10k/50k` (sequential single-char inserts on a document with one unterminated string; p50 per keystroke; bounds 2 / 3 / 5 ms) and re-shape `syntax_reparse_1char_1k` so its samples are **error-free-result** edits (insert inside a comment line or an identifier char in a clean spot) so it measures the incremental reparse the PRD line describes; keep its 8 ms p95 bound | 12/12 + new rows PASS on a quiet box |
| S-I6 | Fold/bracket/injection correctness after error-state edits: `folds_at`, `brackets_at`, `highlight_at` on an error document edited 200 times must equal those computed on a fresh document of the same text (tokens byte-identical) | differential test, 0 diffs |

## Verification
Crate tests + property tests (+ differential fuzz per repo rules, ≥ 120 s), probe numbers before/after (same
seeds), `cargo bench -p scode-syntax`, harness `--all --audit` on a quiet moment, clippy, fmt, whole workspace
at the HEAD total (983) + new with 0 failed.

## Rules
- Worktree `../scode-wt-w70-syntax` on `opt/w70-syntax` from `feat/root-core` HEAD.
- `export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/w70-syntax-target PATH=$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH` in every shell; wait for >= 3 GiB free before cargo; `CARGO_BUILD_JOBS=3`; never two cargo builds at once; never `/tmp`.
- No `docs/` or `specs/` edits; owner amendment text in the note (ADR-0002 / PRD 050 §8: the tree-equality invariant for error text is replaced by the editor-standard oracle). No subagents. `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, no panics on public input.

## Deliverable
`research/notes/w70-syntax.md`. Commit on `opt/w70-syntax`; then exactly:
`hc send t5g 'w70-syntax: DONE <n_rows>/<n_reverted> typing p50 <ms>/<ms>/<ms> ms at 1k/10k/50k error docs <headline>'`.
