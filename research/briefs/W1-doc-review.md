# Brief W1-doc-review — Audit & Optimization Analysis of `crates/scode-doc`

Repository: `/home/thragg/nsh/scode` (branch `feat/root-core`).
Scope: **READ-ONLY on code**. Write ONLY `research/notes/W1-doc-review.md`. Do NOT edit any `.rs` / `.toml` files (a throwaway scratch crate under `/tmp` for prototypes is fine; delete it afterwards).

## Tasks
1. Read `research/notes/W1-doc.md` (the implementer's report and its "Open optimisation opportunities" section), `research/briefs/W1-doc.md`, then `crates/scode-doc/src/{hash,coords,diff,shadow}.rs`, `crates/scode-doc/tests/docsync_props.rs`, `crates/scode-doc/benches/doc_bench.rs`, and `specs/tla/DocSync.tla`.
2. Correctness audit (rank by severity; give `file:line`):
   - Diff tiers: is the reconstruction invariant truly unconditional? Look for: prefix/suffix trimming that misaligns char boundaries, suffix overlapping prefix, CRLF/CR handling at window boundaries, Tier 2 window reconstruction vs. Tier 3 fallback, off-by-one in edit offset conversion (base vs. sequential coordinates), empty old/new, pure insert at EOF, surrogate pair split.
   - `observe` echo reconciliation: can a false positive `echo_hit` ever occur (hash/len pre-filter only, no exact equality), and can a stale `PendingLocalEcho` swallow a real user edit?
   - DocSync traceability: `Observe`/`Drain`/`Resync`/`Send` guards vs. the spec; `MirrorNotAhead`, `GapImpliesPending`, `SendWasSynced` in every path, including `apply_local` (which bumps `rev` while the editor may lag).
   - Coordinate mapping: exotic-break fallback table, CR-only documents, columns on CRLF lines, out-of-bounds and mid-char inputs (must be `Err`, never panic).
   - Panics: any indexing, slicing, `unwrap`, `assert`, or arithmetic overflow reachable from public API input.
   - Dependency rules: `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, no tokio/tree-sitter/nsh/serde_json.
3. Performance audit. Run `cargo bench -p scode-doc` (release, quiet machine) and record medians for every bench. Then find and **prototype** the highest-value optimizations (measure each prototype in a scratch crate against the committed bench; report before/after medians on the same host; label unverified estimates as estimates):
   - `observe` per keystroke at 1 MB (currently O(n) hash + line scan + equality): incremental metadata from applied byte edits (hash re-computation strategy, line-start table patching, `is_ascii`/`exotic_breaks` deltas), lazy/deferred hash, or chunk-limited equality.
   - Tier 2 interning copies (owned `String` line tokens): borrowing `TokenSource` over rope chunks / byte slices.
   - Tier 3 content-defined (rolling-hash) chunking vs. fixed line-group blocks after shifts.
   - Sorted-batch coordinate cursor: chunk-wise memchr/SWAR lane counting instead of char-by-char.
   - `DocSnapshot` line-start `Vec` clone → `Arc<[u32]>` (O(1) snapshot).
   - Tier 3 `rebuild_range` reusing the caller's line-start table.
   - `FastHasher64` throughput (bytes/cycle) and `hash_rope` chunk handling.
   - Allocation profile of the hot paths (count allocs/op if a counting allocator is cheap to wire in the scratch crate).
4. Write a concise report (≤ 90 lines) to `research/notes/W1-doc-review.md`:
   - Verdict: PASS or CHANGES NEEDED
   - Correctness findings with severity, `file:line`, and a concrete fix each
   - Full bench table (name → median)
   - Ranked optimization list: expected gain (measured or estimate), risk, exact implementation sketch, and which bench proves it

Do NOT start subagents. Do NOT edit repository Rust files.
