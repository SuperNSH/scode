# W1-proto-opt — Review findings applied to `crates/scode-proto`

| | |
|---|---|
| Status | Done — F1/F2 + optimizations 1, 2, 3, 5; opt 4 rejected; public API unchanged |
| Owner | W1-proto-opt worker |
| Last updated | 2026-12-14 |
| Depends on | `research/notes/W1-proto-review.md`; `research/briefs/W1-proto.md` |

## Changes
- F1: `TextEdit::range()`/`ByteEdit::range()` build the range by struct literal (no debug-assert path) in `src/edit.rs`; added `range_on_inverted_edits_never_panics`.
- F2: `benches/proto_bench.rs` rewritten on `Bencher` (`bench_local`/`with_inputs`): construction hoisted out of every loop; doc_delta loops now call `validate_edits`; added coalesce + utf16 fixtures.
- Opt 1: `utf16_len` ASCII fast path, scalar loop <32 B, SWAR over `as_chunks::<8>()` (bytes − continuations + 4-byte leads, scalar tail) in `src/edit.rs`; equivalence sweep vs `encode_utf16`.
- Opt 2: in-place write-index `coalesce_edits` (prescan returns untouched when nothing merges; one `String` per run; empty-piece fast paths preserved) in `src/edit.rs`.
- Opt 3: `#[cold]` error helpers in `src/position.rs`/`src/edit.rs` + `#[cold]` `ScodeError::invalid_range`/`out_of_bounds`; `#[inline]` on accessors/constructors and the `merge_override` chain.
- Opt 5: allocation-free lenient parsing (`eq_ignore_ascii_case`, no `to_ascii_lowercase`) in `src/error.rs`/`src/position.rs`.

## Benchmarks (divan medians, AMD EPYC 9634, quoted `cargo bench -p scode-proto` run)
| Bench | Before | After | Δ |
|---|---:|---:|---:|
| range_validation | 2.23 ns | 1.196 ns | −46.4% |
| text_edit_new_len_utf16 | 33.02 ns | 8.095 ns | −75.5% |
| doc_delta_single_edit | 41.08 ns | 1.275 ns | −96.9% |
| doc_delta_multi_edit | 96.25 ns | 3.182 ns | −96.7% |
| config_merge | 8.07 ns | 3.143 ns | −61.1% |
| json_round_trip_doc_delta | 1.026 µs | 519.7 ns | −49.3% |
| coalesce_edits_adjacent_k2 | — | 46.65 ns | — |
| coalesce_edits_adjacent_k10 | — | 137.4 ns | — |
| coalesce_edits_adjacent_k100 | — | 1.186 µs | — |
| coalesce_edits_disjoint_k100 | — | 718.4 ns | — |
| utf16_len_ascii_4kib | — | 41.65 ns | — |
| utf16_len_cjk_4kib | — | 565.4 ns | — |
| utf16_len_emoji_4kib | — | 557.9 ns | — |
| utf16_len_mixed_23b | — | 8.095 ns | — |

Caveat: "Before" is the review table (old benches measured construction), so F2 hoisting — and doc_delta now validating instead of constructing — is part of those rows' deltas; range_validation is the clean opt-3 signal. New rows had no baseline bench.

## Tests run
- `cargo fmt -p scode-proto && cargo test -p scode-proto`: 44 unit + 16 integration passed, 0 failed (3 new unit tests).
- `cargo clippy -p scode-proto --all-targets -- -D warnings`: clean (exit 0).
- `cargo bench -p scode-proto`: exit 0; after-medians above (noting run-to-run host noise on some benches).

Files changed: `crates/scode-proto/src/{edit,position,error,id,config}.rs`, `crates/scode-proto/benches/proto_bench.rs`, plus this note.
