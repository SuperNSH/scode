# W1-doc report — crates/scode-doc (Shadow Document, Rope Mirror, Diff, Coords, DocSync)

Status: DONE. Scope respected: only `crates/scode-doc/` edited (plus this report).
No root `Cargo.toml`, `scode-proto`, `scode-bench`, docs, or git state touched. No subagents, no commit.

## Files created/modified

| File | Lines | Contents |
|---|---|---|
| `crates/scode-doc/src/lib.rs` | 41 | `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, module tree + re-exports |
| `crates/scode-doc/src/hash.rs` | 574 | `FastHasher64` (streaming, segmentation-independent), `hash_bytes/rope/rope_range` (+validating form), line-aligned `BlockHashIndex` |
| `crates/scode-doc/src/coords.rs` | 1143 | byte/char/UTF-16/(line,col) conversions on `&str`, `DocCoords`, explicit `\n`/`\r\n`/`\r` line-start table, exotic-break counting, EOL detection, sorted-batch APIs with single-pass cursor |
| `crates/scode-doc/src/diff.rs` | 970 | 3-tier diff (`DiffScratch` reuse), byte↔UTF-16 edit conversion, validating `apply_*` for string/rope |
| `crates/scode-doc/src/shadow.rs` | 1059 | `ShadowDoc`/`DocSnapshot`/`DocMetrics`/`PendingLocalEcho`, DocSync actions, coord methods via one macro |
| `crates/scode-doc/tests/docsync_props.rs` | 622 | proptest suites + randomized reference model + large-file tests |
| `crates/scode-doc/tests/docsync_props.proptest-regressions` | 5 | proptest-generated seed (batch same-line regression, now fixed in `coords.rs`) |
| `crates/scode-doc/benches/doc_bench.rs` | 201 | Divan: `observe_single_char` (1K/64K/256K/1M), `observe_scattered_edits`, `observe_echo_reconcile`, `diff_block_mode` (1M/10M), `coords_utf16_ascii/unicode`, `batch_5k_diagnostics_coords`, `snapshot_clone` |

## Design points

- Edits are pre-edit (base) coordinates, ascending, non-overlapping (LSP convention); `apply_*` fully validates first, then applies back-to-front.
- Tier 1 prefix/suffix single edit (≤4 KiB middle or pure insert/delete, no imara) → Tier 2 line-window `imara-diff` Histogram with byte-level hunk trimming → Tier 3 block-hash diff over `BlockHashIndex` (> `diff_byte_cap`, 256 KiB), block-token count capped at 262,144.
- Tier 2 verifies window reconstruction and Tier 3 verifies the whole document; any mismatch (incl. hash collision) falls back to one exact replacement edit, so the reconstruction invariant holds for every UTF-8 pair.
- Line semantics are ours, computed from an explicit table: `\n`, `\r\n`, `\r` only. Exotic breaks (`U+000B/000C/0085/2028/2029`) are counted, never line breaks, so `unicode_lines` feature unification cannot drift indices.
- `ShadowDoc` implements DocSync `Observe` (incl. deferred `observe_pending`), `Drain`, `Resync`, `Send`/`mark_sent` gating (`SendWasSynced`: no send while pending or lengths disagree), echo reconciliation via queued `PendingLocalEcho` (len+hash pre-filter, exact chunk equality before counting a hit).

## Verification (all run with `PATH` incl. `~/.cargo/bin:~/.local/bin`)

- `cargo fmt -p scode-doc` — clean.
- `cargo test -p scode-doc` — 27 passed, 0 failed: 19 unit + 8 integration (4 proptest suites × 256 cases, `randomized_100_edit_reference_model` with 220 steps, 1 MB + 10 MB diff, single-line megabyte JSON).
- `cargo clippy -p scode-doc --all-targets -- -D warnings` — clean (no warnings in `scode-doc`).
- `cargo bench -p scode-doc --no-run` — builds; smoke runs: `snapshot_clone` median 561 ns, `observe_echo_reconcile` 256 KiB median 469 µs, `batch_5k_diagnostics_coords` median 835 µs (median of 100 samples, release).
- `cargo tree -p scode-doc | grep -E 'nsh|tree-sitter|tokio|serde_json'` — matches only the two workspace-manifest path strings (`/home/thragg/nsh/scode/...` contains the substring `nsh`); crate-name-only check (`--prefix none | awk '{print $1}'`) is empty. Normal edges: `scode-proto, ropey 1.6.1, imara-diff 0.2.0, memchr, smallvec` only.

## Invariant coverage

- `assert_invariants`: `server_rev <= rev`, `saved_rev <= rev`, `!pending ⇒ mirror_len_utf16 == editor_len_utf16`, `content_hash == hash_rope`, `is_ascii`/`exotic_breaks`/`line_starts` exact, delta-history chain contiguous to `rev`.
- Props compare every conversion + diff application against naive `char`-based references (ASCII, CJK, 4-byte emoji, CRLF/CR, all five exotic breaks); invalid inputs (OOB, non-boundary, surrogate split, inverted/overlapping edits, future `mark_sent`) return `E_PARSE`/`E_CONFLICT`, never panic — `apply_*` leaves inputs untouched on error.

## Open optimisation opportunities

- Tier-3 block boundaries group lines from the window start; insert/delete shifts grouping downstream and can degrade to one large replacement (correct, verified). Content-defined (rolling-hash) boundaries would resync after shifts.
- `observe` recomputes hash + line scan + equality over the whole value per keystroke (O(n) passes); incremental metadata from the applied byte edits would cut the 1 MB observe cost.
- Tier 2 interns owned `String` line tokens into the reused `InternedInput`; a borrowing pass would avoid copies at the price of scratch reuse — measure before changing.
- Sorted batch cursor walks char-by-char; a chunk-wise scan (memchr/SWAR lane counting) would speed MB-scale 5k batches.
- `DocSnapshot` clones the line-start `Vec` (O(lines)); sharing `Arc<[u32]>` would make snapshots strictly O(1) besides the rope clone.
- Tier-3 `rebuild_range` recomputes the old line-start table instead of reusing the caller's (`diff_ropes_with_line_starts` path) for block clipping.
