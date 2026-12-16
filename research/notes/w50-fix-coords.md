# W50 — `w50-fix-coords`: close the W49 findings on the lazy `DocCoords`

| | |
|---|---|
| Status | DONE |
| Owner | w50-fix-coords agent (orchestrator t5g) |
| Last updated | 2026-12-16 |
| Depends on | `research/briefs/W50-fix-coords.md`, `research/notes/w49-review-coords.md`, `research/notes/w47-lazy-coords.md`, `crates/scode-doc/src/coords.rs`, `crates/scode-lsp/src/sync.rs` |

## H01 — narrow edits rewrite shared cache in place (fixed)

- Fix (`crates/scode-doc/src/coords.rs:2835` in `apply_edit:2776`): the cache epoch now advances on every edit. When the cache `Arc` is shared (`Arc::strong_count > 1`) the entries map and memo are cloned first (`clone_line_cache_state:2205`, O(entries) copy paid only then, documented in the `apply_edit` doc) and the clone is adjusted; when unshared, survivors are adjusted and retagged in place (`adjust_line_cache_narrow:2222`), so other holders of the snapshot (e.g. `Arc<DocCoords>` from `Sync::coords`) miss by epoch and recompute from their own rope instead of reading shifted entries. Memo is only adjusted when it belongs to the editing snapshot's epoch, else dropped.
- Defense in depth (`crates/scode-lsp/src/sync.rs:342` gated, `:406` main): `full_len_utf16` is checked against the new rope before `apply_edit`, so a rejected delta never touches the cache.
- Red first (pre-fix, reviewer probe): `A ... retained_old_mm=168 retained_line2col2=Ok(15) want=Ok(14)`; `B failed_did_change ... after_mm=160 after_line2col2=Ok(15) want=Ok(14)`; `E concurrent_retained ... mismatches=716520 first=Some("line_col_to_byte 100,3 got=Ok(1304) want=Ok(1303)")`; new tests asserted `left: Ok(15) right: Ok(14)` (coords + sync) and concurrent mismatches `left: 6789 right: 0`.
- Post-fix probe: A/B/B2/C (4,590 cases)/C2 (1,076+687)/D (26,003)/F all 0 mismatches, E `checks=3286825 mismatches=0`. Tests: `w50_h01_retained_clone_keeps_old_coordinates_after_narrow_edit` (`coords.rs:3639`), `w50_h01_retained_snapshot_readers_survive_narrow_edit_toggles` (`:3661`), `w50_h01_rejected_did_change_leaves_installed_coords_unchanged` (`sync.rs:924`).

## L01 — cache growth bound (fixed)

- Fix: wide invalidation prunes entries at or beyond the new line count and caps the map at 2x the new line count, evicting oldest epoch first (`prune_line_cache_wide:2302`, `evict_line_cache_to_cap:2287`, `line_cache_cap:2283`, applied `coords.rs:2842`); inserts apply the same cap at 2x the inserting snapshot's line count (`:2602`). Bound stated in the `apply_edit` doc.
- Red first (pre-fix): `entries 100000 exceed bound 20` (shrink 100k lines to 10). Test `w50_l01_wide_shrink_prunes_line_cache_to_bound` (`coords.rs:3706`) passes post-fix (entries <= 20).

## L02 — proof hygiene (labelled)

- Adapted red form preserved from W49: on parent `261bfa3` with computations stubbed to the eager count, `allocs=11 bytes=4200732` FAILED at the 65,536-byte bound — the substance of the W47 red run, quoted in `research/notes/w49-review-coords.md`.
- W50 tests need no new API: the sync test uses only pre-W47 public APIs (characterization on `1de2068^1`, red on W47 HEAD pre-fix as quoted above); the coords tests use `apply_edit` (W47 API) and are labelled red-on-HEAD-pre-fix, not parent-red.
- Differential is explicit-oracle: `assert_coords_match_eager` compares lazy `DocCoords` against the eager `*_with` functions over `line_starts_for_rope`, and the H01 retained test runs it against the old text for the retained snapshot. On the eager parent this passed by construction (characterization); on this tree the lazy path is the ropey path, so the guard is real.

## Verification

- `cargo test -p scode-doc -p scode-lsp --all-targets`: 221 passed / 0 failed (217 at HEAD + 4 new); `-- --ignored`: 1 passed (real rust-analyzer). Includes the coords differential + proptests (20,000 random-text + 2,000 apply-edit-sequence cases, fixed corpus) in the scode-doc lib (44 tests).
- LSP text-oracle fuzz: `PROPTEST_CASES=12000000 cargo test --release -p scode-lsp --lib c1_multi_edit_text_oracle` — ok in 174.89 s. W10 `f3_concurrent_starts_spawn_once` ok (1.21 s isolated; also green in-suite).
- `cargo test --workspace --no-fail-fast`: 840 passed / 0 failed / 6 ignored (HEAD 836 + 4 new; `w18_m2` passed in this run). `cargo clippy --workspace --all-targets -- -D warnings` clean; `cargo fmt --all -- --check` clean.

## Bench (W47 rows re-run)

Method: W47 command (`typing_replay_shared` + harness rows) plus `--json` for `cpu_ms_per_1000_edits`; loadavg 4.27/3.94/4.01 (W47 after: ~1.0-2.5).

| Fixture (shared, r0) | CPU ms/1000 edits W47-after -> W50 | Bytes/op W47-after -> W50 |
|---|---|---|
| 128 KiB/64 B | 62.0 -> 57.8 | 16,155 -> 15,381 |
| 1 MiB/64 B | 55.2 -> 54.0 | 17,431 -> 17,442 |
| 10 MiB/64 B | 57.1 -> 63.9 | 19,489 -> 19,507 |
| 10 MiB/1024 B | 56.6 -> 55.9 | 19,489 -> 19,507 |
| 10 MiB single line | 55.1 -> 67.6 | 19,510 -> 19,530 |

10 MiB/64 B stays under the 70 ms gate; sync bench path has cache `strong_count == 1`, so no COW clone is paid there. Harness rows: `coords_batch_5k` p50 0.0164 -> 0.0174 ms (allocs/op 0), `lsp_client_overhead` 0.00055 -> 0.0006 ms, `lsp_diagnostics_5k` 3.46 -> 4.12 ms (allocs/op 10,004 both) — load-dominated at loadavg ~4 vs ~2.5.

## For the owner

- Retained `Arc<DocCoords>` holders on the unshared in-place path lose cache hits after each edit (epoch miss, one recompute per line per snapshot); conversions stay exact. Alternating retained/new readers on one line can ping-pong recomputes (correct, slower) — only the shared-clone path preserves both sides' hits.
- L01 bound caveat: a retained larger snapshot sharing the state can reinsert up to 2x its own line count via the insert cap; the 2x-current bound is enforced at wide edits and for the inserting snapshot.
- After a COW clone, `line_cache_computations` continues from the copied counter value and the two lineages count separately thereafter (previously one shared counter).
