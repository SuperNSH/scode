# W49 — independent audit of the lazy `DocCoords` change (W47, merge `1de2068`)

| | |
|---|---|
| Status | DONE — CHANGES NEEDED |
| Owner | w49-review-coords agent (orchestrator t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/briefs/W49-review-coords.md` (template paths `w33-*` adapted to `w49-review-coords` per dispatch), `research/notes/w47-lazy-coords.md`, `research/notes/w29-perf-doc-proto.md`, `research/notes/w29-perf-lsp.md`, `research/notes/w30-fix-doc-proto.md`, `research/notes/w30-fix-lsp.md`, `research/notes/ROOT-CORE-SUMMARY.md` §12 |

**Verdict: CHANGES NEEDED — 0 critical / 1 high / 0 medium / 2 low.** New-snapshot conversions are exact (0 mismatches in every sweep below); the one high finding is that narrow `apply_edit` mutates the lineage-shared line cache in place, corrupting retained snapshots, concurrent readers, and the installed coords after a rejected `did_change`.

| id | sev | crate | file:line | what | reproducer (command + observed) | invariant | proposed fix |
|---|---|---|---|---|---|---|---|
| W49-H01 | high | scode-doc + scode-lsp | `coords.rs:2644` `apply_edit`, in-place `entries.retain` adjust `:2710`, memo adjust `:2742`, shared `Arc::clone` `:2757` (state `:2200,:2227`); `sync.rs:342,:406` (apply before len check `:343,:407`, install only at `:350,:450`) | Narrow edits (single edit, line count unchanged) keep the same epoch and rewrite shared cache entries/memo to the new rope's coordinates. Any other snapshot of the lineage — a retained `Arc<DocCoords>` from `Sync::coords` (`sync.rs:796`), a clone, a concurrent server→doc conversion (`client.rs:207` fetches the `Arc`, converts unlocked), or the still-installed coords after a rejected delta — reads poisoned entries and returns shifted lines/columns. The mirror rope text itself stays correct; only coordinate conversions are wrong, persisting until a wide edit bumps the epoch. | `cargo run --release --manifest-path research/probes/w49-review-coords/Cargo.toml`: A `retained_old_mm=168 retained_line2col2=Ok(15) want=Ok(14)` (new snapshot `new_mm=0`); B rejected delta (`E_CONFLICT`) leaves installed coords `after_mm=160`, `line2col2=Ok(15)`; E concurrent retained readers `checks=3257170 mismatches=1482511`, first `line_col_to_byte 150,2 got=Ok(1953) want=Ok(1952)` | Snapshot independence of `DocCoords` (eager oracle owns its table; struct doc `coords.rs:2213` "over one rope snapshot") and rejected-delta atomicity (`sync.rs:324` "changes nothing"; len-mismatch returns `Err` before `:450` installs, but after the shared cache is mutated) | Bump the epoch unconditionally in `apply_edit` and never adjust shared entries/memo in place (per-snapshot hits still work; each queried line recomputes once per snapshot), or clone-on-write the cache for the new snapshot. In `sync.rs` check `full_len_utf16` against the new rope before `apply_edit`. Add retained-snapshot, rejected-delta, and concurrent-reader regression tests |
| W49-L01 | low | scode-doc | `coords.rs:2200` entries map, insert `:2474`, wide branch `:2705` | Cache growth is bounded only by the maximum distinct line index ever queried in a lineage, not by current document size: wide invalidations (line-count change, multi-edit, undo batches) bump the epoch without pruning, so stale entries for lines beyond a shrunken document persist until a later narrow edit's retain runs. No cap or bound is documented in the W47 note. Memory-only (one small entry per historic line). | Code inspection (no public cache-size accessor); probe C2 shows multi-edit batches are the wide path (`retained_mm=0`), i.e. repeated undo/redo batches never prune | Cache must be bounded or documented (brief attack list) | Prune epoch-stale entries on epoch bump (or clear when `entries.len()` exceeds a multiple of current `len_lines`), and state the bound in the `apply_edit` doc |
| W49-L02 | low | scode-doc + scode-lsp tests | `w30_regressions.rs:270,:277`; `coords.rs:3520,:3566` | Red-proof hygiene: as committed, the W47 alloc test and both `apply_edit` sequence tests do not compile on the parent (`E0599` on the new `line_cache_computations`/`apply_edit` APIs), and the fixed-corpus + random-text differential tests pass trivially on eager parent code (they assert lazy == the `_with` oracle pre-fix `DocCoords` delegates to). The perf substance is nonetheless real: the adapted test (computations stubbed) reproduces the note's exact red numbers on `261bfa3`. Graded low, not medium, for that reason. | Parent worktree `cargo test -p scode-lsp --test w30_regressions w47_...`: as-committed `E0599` x2; adapted `allocs=11 bytes=4200732` FAILED at bytes bound 65536 (`w30_regressions.rs:282`), matching `w47-lazy-coords.md` | Red-first tests must fail on pre-fix code as committed (brief step 2) | Future red tests use only pre-existing public APIs (allocator counts were already available here); keep the exact red form in the note |

## Behaviour changes beyond the W47 note's row (step 1, `git diff 1de2068^1..1de2068`)

- `sync.rs`: only the two reported swaps (gated `:342`, main `:406`); no ordering, flush, or gating change. Test harness gains `ALLOC_BYTES` counting (`realloc` counts new size) — instrumentation only.
- `coords.rs` beyond the row: new pub `apply_edit` (`:2644`) and `line_cache_computations` (`:2767`); `exotic_breaks()`/`line_starts()` become lazy `OnceLock`s (same values, scan deferred); `len_lines` via ropey when no exotic breaks; `batch_*` become per-item loops on the ropey path (error-prefix semantics preserved, verified in probe C); `apply_edit` epoch rules (wide on line-count change, multi-edit, >4096-line span `:2687`, malformed endpoints, exotic zero-crossing); the line cache and its computation counter are shared across the lineage via `Arc` (this is W49-H01); `utf16_index_cache` is reset per `apply_edit` (index rebuild per snapshot, already owned in the note).
- No dependency or `Cargo.toml` changes (empty diff); no public API removals (two additions only); 3 proptest regression seeds added (`crates/scode-doc/proptest-regressions/coords.txt`).

## Red-proof results (step 2, parent `261bfa3` scratch worktree, own target dir)

- `w47_did_change_10mib_touches_few_lines_and_allocs_little`: as-committed E0599 on parent; adapted form FAILED bytes=4,200,732 > 65,536 (allocs=11 within bound 32) — red substance confirmed exactly as noted.
- `lazy_coords_match_eager_on_fixed_corpus` (`coords.rs:3499`): passes on eager parent by construction — equivalence guard, not a red regression test.
- `lazy_coords_match_eager_random_text` (`coords.rs:3539`, 20,000 cases): same, passes on parent by construction.
- `lazy_coords_apply_edit_single_line_reuses_lineages` (`coords.rs:3520`): E0599 on parent (new API), not red-runnable as committed.
- `lazy_coords_apply_edit_sequences_match_eager` (`coords.rs:3566`, 2,000 cases): E0599 on parent; its 3 saved seeds failed against intermediate lazy code during development, not against the eager parent.

## Attack results (step 3, `research/probes/w49-review-coords/`, naive-oracle probe)

- A retained snapshot after one narrow insert at offset 0: new snapshot exact, retained snapshot 168 mismatches, line 2 col 2 -> byte 15 instead of 14.
- B rejected `did_change` (wrong `full_len_utf16`): installed and retained coords both poisoned (160 mismatches); successful delta contrast: installed exact, retained poisoned (168), `text_snapshot` correct throughout.
- C exhaustive sweeps with full cache warm before every edit (CRLF split/merge at line start/end, CR-only, exotic, CJK/emoji/4-byte boundaries): 4,590 single-edit cases new `warm_mm=0 new_mm=0`, retained poisoned in 1,472 cases (33,803 mismatches); 1,076 multi-edit (wide) cases new and retained both 0; 687 undo round-trips 0.
- D chunk boundaries: CRLF/CR/LF at filler lengths 0..6000, plus 2-byte/4-byte prefixes and a 2,000-line prefix — 26,003 cases, 0 mismatches (ropey chunk-line-start handling is exact, including CRLF split across chunks).
- E concurrency: 3 retained-snapshot reader threads vs 240 narrow toggle edits on the main thread — 1,482,511 of 3,257,170 checks returned values wrong for the retained snapshot.
- F flush/full-send: Full-kind flush after a CRLF-merge deletion and max-changes collapse both send byte-exact full text; revision-gap rejection occurs before `apply_edit` and is unaffected.

## Guard results (step 4, all run by reviewer on this tree)

- `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean.
- `cargo test -p scode-doc -p scode-lsp --all-targets`: 217 passed / 0 failed / 1 ignored (12 binaries; W47 note says 216 — recount is 217, immaterial). Includes the 12,722-case differential (`utf16_to_byte_in_str_differential_matches_oracle`, asserts >= 12,000), both lazy proptests (20,000 + 2,000), `f3_concurrent_starts_spawn_once`, and the W47 alloc test.
- `-- --ignored`: 1 passed (real rust-analyzer server test, 4.58 s).
- LSP text-oracle: `PROPTEST_CASES=12000000 cargo test --release -p scode-lsp --lib c1_multi_edit_text_oracle` — ok in 166.64 s, 0 failures.
- `cargo test --workspace --no-fail-fast`: 835 passed / 1 failed / 6 ignored. Sole failure is the documented `w18_m2` watcher load flake (`scode-app`), passes isolated in 0.77 s — 836 tests accounted, matching the brief's expectation at `1de2068`.
- TLC not run: no spec-action behaviour changed (`LspSync.tla` is version-only; the line cache is not modeled), per the brief's condition.

## Re-measured numbers (step 5, loadavg noted)

- scode-doc (W29 probe README command, this tree, load 4.45): `coords_batch_5k_ascii_256k` p50 16,796 ns (W29: 17,106), `coords_batch_5k_unicode_256k` 67,022 ns (69,896), `coords_byte_to_line_col_unicode_warm` 203 ns (220), `utf16_to_byte_in_str_unicode_at_end_256k` 55,053 ns (W30 after: ~55.3 us). All `CHECK` lines 0 mismatches, incl. the 12,722-case corpus. No regression.
- scode-lsp / shared path (`scode-bench`, load 4.9): `typing_replay_shared` 10 MiB/64 B r0 CPU 59.4 ms/1000 edits (W47: 1976.7 -> 57.1), 1 MiB/64 B r0 54.4 (55.2) — headline gain reproduces. `did_change` 10 MiB alloc test: allocs=10, bytes=6,416, line_computations=1 (W47: 10 / 6,320 / 1; bounds 32 / 65,536 / 64) — reproduces.
- Harness rows at load 4.25 (W47 after-values at load ~2.5): `coords_batch_5k` p50 0.0288 ms vs 0.0164 (ShadowDoc path, untouched by W47; allocs/op 0 in both) and `lsp_diagnostics_5k` 4.939 ms vs 3.46 (allocs/op 10,004 identical) — load-dominated differences, no gain or regression established at unequal load; not counted as findings.
- The W29 LSP probe no longer compiles on this tree (one error: `convert_diagnostics` owned-params signature at `features.rs:100`, drifted since W30, unrelated to W47), so LSP headline numbers above come from `scode-bench` + the alloc test instead.

## For the owner

- Land the W49-H01 fix before relying on retained `Arc<DocCoords>` snapshots across edits (any conversion racing a keystroke, and any conversion after a rejected delta, can be off by the edit delta on later lines). Suggested tests: retained clone after a narrow edit, rejected-`did_change` conversion invariance, retained-snapshot concurrent readers — all three fail on this tree today via probe sections A/B/E.
- Decide the cache bound for W49-L01 (prune on epoch bump or document historic-max bound); the growth is memory-only.
- Refresh `research/probes/w29-perf-lsp/` for the `features.rs:100` signature drift at the next perf pass; its README command currently fails to build.
- Audit hygiene: never share one `CARGO_TARGET_DIR` between worktrees of this repo — cargo fingerprints collide across paths (hit once during this review, recovered by rebuilding in the own target dir). Scratch worktree removed; tree clean except this note and `research/probes/w49-review-coords/**`.