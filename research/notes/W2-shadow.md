# W2-shadow — report

| | |
|---|---|
| Status | Done |
| Owner | W2 agent |
| Last updated | 2026-12-14 |
| Depends on | W1-doc-review (Findings 2, 4, 6; Opts 1, 7), W1-bench-harness, brief W2-shadow |

Scope: only `crates/scode-doc/src/shadow.rs`, `tests/docsync_props.rs` (+ this note).

## Correctness (DocSync guards)
- Finding 2: `apply_local` returns `E_CONFLICT` while `pending`, touching nothing; test `apply_local_while_pending_is_e_conflict_finding2`.
- Finding 4: `mark_sent` checks synced (`!pending` + lengths) BEFORE duplicate-rev return; `assert_invariants` adds `SendWasSynced` (tracked `last_send_was_synced`, cleared on edit/observe_pending), server/saved floors, `content_hash()==hash_rope`, ascii/exotic/line-table accuracy, echo rev==current. Tests cover duplicate-while-pending, shrink/equal `observe_pending`, and drain edges (equal=no-op; shrink catches down; no-pending documented catch-up).
- Finding 6: `apply_local` clears stale echoes (latest only, `rev==current` checked on match/prune); test `apply_local_prunes_stale_echoes_finding6`.

## Optimizations (shadow.rs only)
1. Lazy `line_starts: OnceLock<Arc<[u32]>>` on `ShadowDoc` + `DocSnapshot`: reset to empty on edit when `exotic_breaks==0` (ropey native O(log N) lines, mid-CRLF verified to match coords); explicit table only when exotic>0 or on demand (`line_starts()`, batches). Snapshot copies `Arc` clone = 0 allocs.
2. Incremental `exotic_breaks` over changed bytes only (removed scan skipped when old count is 0; memchr candidates for U+000B/C, U+0085, U+2028/29); `is_ascii` O(1) via rope byte/char counts.
3. Lazy `content_hash()` via `OnceLock<u64>` (0 ns while typing; snapshot copies cached value only). Echo: `PendingLocalEcho` stores lengths + O(1) 3-point fingerprint (first/edit-site/last 32 B, char-aligned) + `sample_byte`; no full hash/UTF-16 rescan, exact `rope_equals_str` confirms hits.
4. No redundant equality pass in `observe`: own Tier-1 path (forward prefix memcmp + forward shifted suffix scan, single edit) for localized middles, falling back to `diff_ropes_with_line_starts` with cached/local table (post-verify kept only on fallback). This avoids the diff engine's internal line-start scan + duplicate equals passes on the typing path.

## Bench: before (W1 baseline) -> after (this run, release, --audit exit 0)
| Scenario | p95 before | p95 after | allocs before | allocs after | Target p95 |
|---|---:|---:|---:|---:|---:|
| observe_typing_10k_lines | 1.7662 ms | 0.0297 ms (~59x) | 7.49 / 60432 B | 3.77 / 275 B | <=0.15 ms, <2 KB |
| observe_typing_large 1 MiB | 2.3500 ms | 0.0600 ms (~39x) | 7.49 / 120438 B | 3.77 / 275 B | <=0.25 ms, <2 KB |
| observe_typing_large 10 MiB | 32.3133 ms | 1.3226 ms (~24x) | 7.49 / 960528 B | 3.77 / 275 B | <=2.5 ms, <4 KB |
| apply_local_echo_reconcile | 0.6632 ms | 0.0098 ms (~68x) | 7.00 / 33055 B | 4.00 / 159 B | <=0.10 ms, <1 KB |
| snapshot_10mb | 0.0231 ms | 0.0001 ms (~100 ns display res.) | 1.00 / 694328 B | 0.00 / 0 B | <=0.0005 ms, 0 B |

Local pre-change run agreed with W1 (10k 1.3502 ms, 1 MiB 2.4641 ms, 10 MiB 24.8280 ms, echo 0.6936 ms, snapshot 0.0234 ms / 694328 B/op). All targets met with margin.

## Verification
- `cargo fmt -p scode-doc` clean; `cargo test --workspace` pass (doc 19 unit + 13 props incl. 5 new tests); `cargo clippy --workspace --all-targets -- -D warnings` clean; bench audit above exit 0.
- API breaks (per brief): `content_hash` field -> `content_hash()` method (2 test sites updated); `PendingLocalEcho.expected_hash` -> `expected_fingerprint` + `sample_byte`. No scode-bench changes needed.