# W1-proto-review — Audit & optimization analysis of `crates/scode-proto`

| | |
|---|---|
| Status | Done — read-only audit; no Rust code changed |
| Owner | W1-proto-review worker |
| Last updated | 2026-12-14 |
| Depends on | `research/briefs/W1-proto-review.md`; `docs/prd/030-architecture.md` §4, §7, §8; `docs/project-structure.md` §2–§3 |

## Verdict: CHANGES NEEDED (minor)

One debug-only panic path (F1) and benchmark gaps (F2); every other checked invariant passes. F1 does not panic in release builds.

## Correctness findings

- **F1 (low, debug-only panic):** `TextEdit{start_utf16:9,end_utf16:3}.range()` (`src/edit.rs:98-99`) panics in debug via `Utf16Range::new_unchecked_ordered`'s `debug_assert!` (`src/position.rs:202`); `ByteEdit` identical (`src/edit.rs:200-201` → `src/position.rs:98`). Reproduced via `catch_unwind` scratch harness: debug panics, release returns inverted `(9,3)` whose `len`/`contains` stay safe. Fix: build the range by struct literal inside `range()` (fields are pub) or drop the `debug_assert!` on this internal path; add an inverted-`range()` test (the validate props in `tests/proto_props.rs` never call `range()` on inverted edits).
- **F2 (bench gaps, not code bugs):** no `coalesce_edits` bench exists (`benches/proto_bench.rs` has only 6 benches at :15,:25,:43,:51,:66,:86); `doc_delta_*` measure construction + `len` only, never `validate_*`/`coalesce` (:43-63); `text_edit_new_len_utf16` allocates a fresh `Arc<str>` inside the loop (:25-28), so its median mostly measures construction (pure-count scratch loop on same string: 7.5 ns vs bench 33.02 ns — different harnesses, indicative only).

## Invariants verified PASS

- **Attrs/docs:** `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` at `src/lib.rs:1-2` (clean build under deny).
- **Error codes:** exactly 11 variants + strings `E_IO`…`E_INTERNAL` (`src/error.rs:15-85`; `ALL` :54; serde renames = `as_str`); exact-match integration test at `tests/proto_props.rs:12` (030 §7).
- **No release panic on overflow/`u32::MAX`/inverted:** saturating/wrapping/`try_from…unwrap_or(u32::MAX)` arithmetic (`src/position.rs:118,222`; `src/id.rs:75,128`; `src/edit.rs:17,80,183,271`); validation is comparisons-only (`src/position.rs:158,262,396`; `src/edit.rs:104,206`); no indexing/division in prod code (grep of pre-`#[cfg(test)]` sections).
- **Leaf deps / public API:** normal deps only serde/smallvec/thiserror (`crates/scode-proto/Cargo.toml:8-11`; `cargo tree -e normal` verified); `serde_json` dev-only (`Cargo.toml:16`) and `#[cfg(test)]`-only in src; zero `serde_json::Value`/`tokio`/`nsh` hits in src or public re-exports (`src/lib.rs:24-35`) — per 030 §3 rules 1–2, project-structure §3.1. (thiserror is macro-only; §2's table lists serde+smallvec only, but §3 forbids nothing used.)
- **Shapes:** 030 §4 `TextEdit` (`src/edit.rs:22-29`) and `DocDelta` (`src/edit.rs:287`, plus additive `origin` covering §4's `ExternalReload` marker); §7 fields incl. JSON `source` key (`src/error.rs:141-153`); §8 merge = `Some` wins (`src/config.rs:247-257`).

## Verification (this host, 2026-12-14)

| Command | Result |
|---|---|
| `cargo test -p scode-proto` | 41 unit + 16 integration passed, 0 failed (exit 0) |
| `cargo clippy -p scode-proto --all-targets -- -D warnings` | clean (exit 0) |
| `cargo bench -p scode-proto` (divan medians, AMD EPYC 9634) | `range_validation` 2.23 ns; `text_edit_new_len_utf16` 33.02 ns; `doc_delta_single_edit` 41.08 ns; `doc_delta_multi_edit` 96.25 ns; `config_merge` 8.07 ns; `json_round_trip_doc_delta` 1.026 µs |
| `cargo tree -p scode-proto -e normal` | serde/smallvec/thiserror only (+ their proc-macro deps) |

## Ranked optimizations

**P0 — fix benches first:** hoist construction out of `text_edit_new_len_utf16`/`doc_delta_*`/`json_round_trip_doc_delta` (`benches/proto_bench.rs:25-28,43-63,86-94`); add `coalesce_edits` benches (adjacent k=2/10/100, disjoint k=100) and long-string `utf16_len` fixtures (4 KiB ASCII/CJK/emoji) before applying #1–#2.

1. **`utf16_len` ASCII fast path + byte-class/SWAR counting** (`src/edit.rs:16-18`; `TextEdit`/`ByteEdit::new_len_utf16` :86,:188). Sketch: `if text.is_ascii() { return u32::try_from(text.len()).unwrap_or(u32::MAX) }`; short (<32 B) scalar loop `units += (!is_continuation(b) as u32) + (b >= 0xF0) as u32` (units = bytes − continuations + 4-byte leads); long: safe SWAR over `chunks_exact(8)` — continuation count via `(x & 0xC0C0…) ^ 0x8080…` + zero-byte detect `(z.wrapping_sub(0x0101…) & !z & 0x8080…).count_ones()`, F0-lead count via `((x>>4) & 0x0F0F…) ^ 0x0F0F…`, scalar tail. No `unsafe` needed.
   **Measured prototype** (release scratch loops, same host): 4 KiB ASCII 1195→37 ns (~32×); 4 KiB CJK/mixed/emoji 1051–1224→642–743 ns (~1.6×; byte-scalar alone ~1.3×); short 23 B mixed string 7.5→7.7 ns scalar / ~9.8 ns SWAR (~1.0× — keep scalar under 32 B). Caching the length in `TextEdit`: rejected (+padding per edit, pub-field/deserialize staleness).
2. **In-place batched `coalesce_edits`** (`src/edit.rs:252-283`). Today `drain(..)` into a fresh list (:257) plus per-merge `String` → `Arc::from(text)` (:271-274) recopies accumulated text every merge — O(k²) bytes for a k-run. Sketch: prescan `windows(2).any(mergeable)` → return untouched if none; else write-index compaction (`swap(write,i)`, scan run by accumulated end, one `String::with_capacity(saturating-total)` per run, assign `Arc` once, `truncate(write)`), keeping empty-piece fast paths (:265-268).
   **Measured prototype** (input clone per iter in both arms): adjacent k=2 60.2→56.9 ns (1.06×), k=10 329→123 ns (2.7×), k=100 4999→934 ns (5.3×), disjoint k=100 825→515 ns (1.6×); output-identical on all fixtures.
3. **`#[cold]` error paths + `#[inline]` accessors** (crate has 0 of either today). Sketch: `#[cold] fn range_err(what,start,end,doc_len)` with `format!` inside, called from `validate` bodies (`src/position.rs:158,262,396`; `src/edit.rs:104,206,341,360`); mark `ScodeError::invalid_range/out_of_bounds` (`src/error.rs:197,205`) `#[cold]`; add `#[inline]` to `len/contains/overlaps/is_empty/old_len_*/new_len_*/is_noop/range/edits_slice/as_u32/new` and the `merge_override` chain (`src/config.rs:122,187,247`). Expected (**estimate, unverified**): smaller Ok-path code + no cross-crate call overhead without LTO (up to ~10–30% on the 2.23 ns `range_validation` non-LTO); ~0% under release thin-LTO (030 §11). A/B in bench after P0.
4. **Layout — defer, breaking changes only.** Measured `size_of`: `TextEdit`/`ByteEdit` 24 B, ranges 8 B (already minimal, no gain); `ScodeError` 80 B (= `ScodeResult<ByteRange>`): `String`→`Box<str>` fields → ~56 B (−30%, identical JSON) but pub-field types change (ADR); `WorkspaceConfigPatch` 96 B / `DocumentConfigPatch` 80 B are 5×`Option<usize>` — u32 caps halve them but break pub `usize`; `DocDelta` 88 B is dominated by `EditList` 56 B (`SmallVec<[TextEdit;2]>`) — capacity 1 saves 24 B but spills multi-edit deltas; measure first.
5. **Cold-path allocation removal (last):** `ErrorCode::from_code_str` (`src/error.rs:98`) and `EolKind::from_str` (`src/position.rs:465`) allocate via `to_ascii_lowercase()`; use `eq_ignore_ascii_case` literal matches (exact-code loop `src/error.rs:90-95` is already alloc-free). Saves one alloc per lenient parse; cold path, ~0 hot effect. `json_round_trip` (1.026 µs) is serde_json allocation-bound; borrowed-wire redesign (`DocDelta<'a>`) is breaking — rejected.

Method: scratch crate in `/tmp/opencode/w1proto-check` (path-dep on scode-proto; `size_of`, `catch_unwind`, prototype timings with equivalence asserts incl. a 5000-char pseudo-random string for SWAR) — deleted after use. Prototype speedups are release loops on this host, not committed benchmarks; re-measure after P0 before claiming them. Residual theoretical panic: `String::with_capacity` at `src/edit.rs:271` needs two live `Arc<str>` totalling >`isize::MAX` bytes — not physically reachable.