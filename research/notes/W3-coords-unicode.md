# W3-coords-unicode — Unicode single-conversion gap closed
| | |
|---|---|
| Status | Done |
| Owner | W3-coords agent |
| Last updated | 2026-12-14 |
| Depends on | `research/briefs/W3-coords-unicode.md`; `research/notes/W2-coords.md` |

## What changed
- **`Utf16Index` (new, `pub(crate)`)**: one-pass build copies the rope text once into an `Arc<str>` and records `(byte_start, utf16_start)` tables (`Arc<[u32]>` x2) for 32-byte char-aligned blocks; a conversion is a branchless binary search plus SWAR counting over at most one block, with zero ropey tree walks. The index keeps a clone of its source rope and matches via `Rope::is_instance` (shared-root Arc identity), so staleness is O(1) and sound: ropey edits copy-on-write to a new root, and mismatches fall back to the preserved walk implementations.
- **Wiring (all existing signatures preserved)**: new `byte_to_utf16_usize_with_index` / `utf16_to_byte_usize_with_index` (plus u32 `*_with_index` overloads taking `Option<&Utf16Index>`) back the existing `*_usize` / `*_with` entry points; `None` uses a thread-local one-entry cache (full index for Unicode ropes up to 8 MiB, lengths-only entry for ASCII), so `ShadowDoc` through `*_with` (in untouchable `shadow.rs`) hits the index too. `DocCoords` lazily builds its own index (`OnceLock`, Unicode paths only) for `byte_to_utf16` / `utf16_to_byte` / `byte_to_line_col` / `line_col_to_byte`; the `*_rope` helpers benefit via the cached `*_usize` cores. ASCII never builds a text copy; ropes over 8 MiB (thread-local cache) or over the u32 range (block tables) use the walk fallbacks.
- **`validate_byte` trimmed**: each conversion path does at most one char-boundary check (one walk in the fallback, one O(1) byte test on the index); the ASCII branch does zero walks and one bounds compare against stored lengths.

## Numbers (this VM, Divan median, `cargo bench -p scode-doc --bench doc_bench -- coords`)
| Metric | Before (measured here) | After | Target | Verdict |
|---|---|---|---|---|
| `coords_utf16_unicode` | 487.5 µs | **96.7 µs** | ≤150 µs | **PASS** |
| `coords_utf16_ascii` | 5.28 µs | 7.28 µs | ≤4 µs | MISS (already missed at 5.28 µs; +2 µs is the thread-local cache lookup per call) |
| `batch_5k_diagnostics_coords` | 15.38 µs | 15.6 µs | was PASS | PASS, unchanged |

Notes: the bench iterates 785 offsets x 3 conversions (the brief's "~269" matches the rope chunk count); one ~650 µs slowest sample appears every run (first-touch/build outlier), medians unaffected. Scratch-crate medians (same bench pattern): preserved walk 611 µs, ropey-native two-walk 462 µs, per-chunk index + one walk 296 µs, per-chunk stored text 242 µs, 64-byte-block stored text 85 µs, 32-byte block + branchless search + small-slice SWAR 69 µs — hence 32-byte blocks and the branchless search (`partition_point` mispredicts on random offsets). Rejected: one-walk `chunk_at_byte` + `try_char_to_utf16_cu` still costs two walks because ropey 1.6.1 exposes no chunk-plus-UTF16-base API (its `TextInfo`-returning chunk getters are `pub(crate)` inside ropey).

## Verification
- `cargo test -p scode-doc`: all pass (31 lib incl. 3 new unit tests — index vs naive and vs walk exhaustively on empty / 1-char / CJK / emoji / CRLF / exotic-break / ~19 KiB chunk-spanning texts, stale-after-edit fallback, same-length-swap cache invalidation; 8 in `coords_edge_cases` incl. 2 new public-API tests; 12 diff; 13 docsync props). Existing `*_rope` vs `*_with` exhaustive parity tests pass; error kinds/messages preserved.
- `cargo clippy -p scode-doc --all-targets -- -D warnings` clean; `cargo fmt -p scode-doc -- --check` clean.
- Deviation: verification used this worktree's private gitignored `target/` instead of the brief's `/tmp/opencode/w3-coords-target` (its bench binary lacked +x on this mount and `/tmp` was ~92% full); same no-clobber intent.