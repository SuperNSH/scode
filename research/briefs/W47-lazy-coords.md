# W47 — `w47-lazy-coords`: lazy, edit-local `DocCoords` (the remaining per-edit O(n) in the typing pipeline)

| | |
|---|---|
| Status | active |
| Owner | orchestrator (t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/notes/w43-shared-doc-app.md` (attribution: `DocCoords::from_rope` full-rope scan per delta dominates the shared path: 1890 ms CPU/1000 edits at 10 MiB/64 B vs 75 at 128 KiB), `research/notes/w30-fix-lsp.md` (O2), `research/notes/w29-perf-lsp.md`, `crates/scode-doc/src/coords.rs`, `crates/scode-lsp/src/sync.rs`, `crates/scode-bench/src/scenarios.rs` (`typing_replay_shared`) |

## Goal
Make the LSP mirror's coordinate structure incremental so an edit costs O(log n + edited-line length), not O(document).

1. **`DocCoords` goes lazy (scode-doc, `coords.rs`).** Line starts come from ropey's own line index (O(log n));
   the per-line UTF-16 length is computed on demand and cached per line (cache keyed by line index; on an edit,
   invalidate only the edited line, or every line ≥ the edit when the edit changed the line count; a generation
   tag guards staleness). `from_rope` becomes O(1); `apply_edit` O(1) invalidation; conversions
   (`utf16_to_byte`, `byte_to_utf16`, `byte_to_line_col`, `line_col_to_utf16`, batch forms) O(log n + line length)
   with a warm cache. Keep the eager table available behind a flag only if a caller needs worst-case bounds
   (grep first; the LSP server→doc and doc→server conversions are per-request, not per-document).
2. **`DocumentSync::did_change` (scode-lsp, `sync.rs`) uses the incremental structure**: rope edit + O(1)
   invalidation; no `from_rope` on the delta path. The flush/full-send path may still materialize what it needs.
3. **Proof.** Differential: every conversion equals the eager table's result on the 12 722-case coords corpus
   plus random edit sequences (proptest ≥ 20 000 cases: CJK/emoji/CRLF/CR-only/4-byte chars at block edges);
   the LSP text-oracle fuzz (≥ 120 s) and the W10 concurrent fuzz stay green. Red-first: an allocation/complexity
   test — `did_change` on a 10 MiB doc must touch ≤ 64 lines (count line-cache computations) and allocate ≤ 32;
   today it scans all 163 840 lines.
4. **Measure.** `cargo run --release -p scode-bench -- --scenario typing_replay_shared` (and `_echo`): expect
   10 MiB/64 B from 1890 ms → ≤ 150 ms CPU/1000 edits (the 128 KiB floor is 75); report the table (all sizes,
   load noted). Harness rows `lsp_client_overhead`, `lsp_diagnostics_5k`, `coords_batch_5k` unchanged or better.

## Rules
Worktree `/home/thragg/nsh/scode-wt-w47-lazy-coords` on `opt/w47-lazy-coords`. Scope: `crates/scode-doc/src/coords.rs`
(+ its tests), `crates/scode-lsp/src/sync.rs` (+ tests), `crates/scode-bench/**` (the complexity probe if needed),
`research/notes/w47-lazy-coords.md`. `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, `ScodeResult<T>`, no
panics on public input, no new dependencies, the UTF-16 edit contract (ADR-0002) byte-exact. Memory rule: before
every cargo invocation check `free -m` and wait (10 s steps, up to 10 min) until ≥ 3 GiB are available, then
`CARGO_BUILD_JOBS=3`; never two cargo builds at once; never `/tmp`; no subagents. `CARGO_TARGET_DIR=$HOME/cache/w47-lazy-coords-target`,
`TMPDIR=$HOME/cache/tmp`. Re-verify: `cargo test -p scode-doc -p scode-lsp --all-targets` (+ `--ignored`), the
differential and LSP fuzz suites, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all
-- --check`, `cargo test --workspace --no-fail-fast` (expect 822+ / 0 failed). Report `research/notes/w47-lazy-coords.md`
(≤ 80 lines): design (file:line), the red run, differential results, bench table, floors, "For the owner".
Commits `perf(scode-doc,scode-lsp): …` + `docs(notes): …`. Finish with exactly
`hc send t5g 'w47-lazy-coords: DONE <n_items>/4 <headline: CPU/1000 edits at 10 MiB before→after>'` — then stop.
