# W29 — `w29-perf-doc-proto`: scode-doc + scode-proto to the floor

| | |
|---|---|
| Status | complete. Box loaded throughout (1-min loadavg 7.44 before / 7.48 after, sibling `rustc` present): **p95 untrusted**, p50/min + same-run oracle ratios used. All `CHECK` differentials pass |
| Owner | `w29-perf-doc-proto` (orchestrator terminal t5g) |
| Last updated | 2026-12-15 |
| Depends on | `research/briefs/W29-common.md`, `research/briefs/W29-perf-doc-proto.md`, `crates/scode-doc/src/{shadow,diff,coords,hash}.rs`, `crates/scode-proto/src/edit.rs`, `docs/prd/040-editor-substrate.md` §8, `docs/adr/0002-editor-delta-contract.md`, `specs/tla/DocSync.tla` |

Method (verified): probe binary in `research/probes/w29-perf-doc-proto/` (--release, ≥3 warm-up + ≥30 samples, batched where ns-scale, `black_box` in/out, allocator from `crates/scode-bench/src/alloc_tracker.rs` via `#[path]`); in-run oracles memcpy/memcmp/memchr/hash. In-tree oracles named as guards below: naive `String` models in `crates/scode-doc/tests/docsync_props.rs:19`, `randomized_100_edit_reference_model` (:429), reconstruction via `apply_byte_edits_to_string`.

## 1. Hot-path map (p50 / min / p95* ns unless ms shown, allocs/op, alloc bytes/op)

| Path (`fn`, file:line) | p50 | min | p95* | allocs | B/op | PRD budget | Verdict |
|---|---|---:|---:|---:|---:|---|---|
| `diff_ropes` Tier-3 scattered 10 MiB (`diff.rs:1767`) | 3.770 ms | 2.949 ms | 8.105 ms | 30.0 | 10,804 | ≤5 ms p95 @10 MB (`040:162`) | PASS p50/min, p95* untrusted |
| `diff_ropes` Tier-2 scattered 256 KiB (`diff.rs:1767`) | 0.385 ms | 0.344 ms | 2.955 ms | 17.0 | 1,152 | 5 ms p95 (`crates/scode-bench/src/audit.rs:78`) | PASS, 13× margin |
| `ShadowDoc::observe` Tier-1 single, 256 KiB (`shadow.rs:1124`) | 10.2 µs | 9.7 µs | 12.2 µs | 4.0 | 360 | 2 ms p95 10k-line class (`audit.rs:80`) | PASS |
| `ShadowDoc::observe` Tier-1 single, 10 MiB (`shadow.rs:1124`) | 0.819 ms | 0.637 ms | 4.122 ms | 4.0 | 360 | 16 ms keystroke class (`040:160`) | PASS |
| `ShadowDoc::observe` scattered fallback, 10 MiB (`shadow.rs:963`) | 5.388 ms | 4.491 ms | 11.699 ms | 37.0 | 1,060,164 | 5 ms diff class (`040:162`) | MISS p50 → O1 |
| `ShadowDoc::observe` scattered fallback, 256 KiB (`shadow.rs:963`) | 0.330 ms | 0.310 ms | 0.520 ms | 23.0 | 34,640 | 5 ms (`audit.rs:78`) | PASS, → O1 |
| `apply_local`+echo pair, 256 KiB (`shadow.rs:1149`) | 9.4 µs | 8.7 µs | 11.2 µs | 5.0 | 278 | none (`audit.rs` NoBudget) | — |
| `apply_edits_to_rope` single insert, unicode 256 KiB (`diff.rs:2000`) | 1,287 ns | 1,176 ns | 1,535 ns | 6.0 | 4,152 | none | floor = raw insert 470 ns |
| `batch_byte_to_line_col` 5k ascii / unicode (`coords.rs:1627`) | 17.1 / 69.9 µs | 17.1 / 68.5 µs | 18.9 / 83.4 µs | 0.0 / 1.0 | 8 / 72 | none | steady-state ~0 allocs |
| `byte_to_utf16`/`utf16_to_byte`/`byte_to_line_col` warm unicode | 44 / 49 / 220 ns | 44 / 48 / 214 ns | 82 / 97 / 244 ns | 0 | 0 | none | floor (index+SWAR block) |
| `ShadowDoc::snapshot` 10 MiB (`shadow.rs:1330`) | 11 ns | 11 ns | 11 ns | 0 | 0 | none | floor (shared rope root) |
| `ShadowDoc::text` 10 MiB (`shadow.rs:807`) | 2.771 ms | 2.527 ms | 6.985 ms | 2.0 | 16,253,000 | none | → O2 |
| `line_text` all 6,553 lines, 256 KiB (`shadow.rs:812`) | 3.464 ms | 2.226 ms | 10.769 ms | 11,909 | 537,727 | none | → D2 (1.82 allocs/line) |
| `hash_rope` 10 MiB (`hash.rs:153`) | 1.530 ms | 0.946 ms | 2.227 ms | 1.0 | 72 | none | 1.9× memcmp time |
| `BlockHashIndex::build_str` 10 MiB/16 KiB (`hash.rs:385`) | 3.462 ms | 3.241 ms | 4.241 ms | 3.1 | 5,259,272 | none (`040` §7 block mode) | = scan+hashes |
| `TextEdit::new_len_utf16` 4 KiB cjk/emoji (`edit.rs:135`) | 624 / 617 ns | 603 / 589 ns | — | 0 | 0 | none | ns-scale |
| `DocDelta` serde ser-only / parse-only, 1 edit (`edit.rs:416`) | 192 / 321 ns | 186 / 307 ns | 207 / 389 ns | 1 / 2 | 256 / 29 | none | parse dominates → N3 |

## 2. Opportunities, ranked by measured gain

| id | Change (file:line) | Measured before → after | Invariant + guard | Effort | Verdict |
|---|---|---|---|---|---|
| O1 | `observe_diff_apply` fallback: skip `line_starts_for_rope` pre-scan when `old_len` or `new_len` > `diff_byte_cap` (keep cache hit); tier2 recomputes into scratch when table empty (`shadow.rs:1059`; `diff.rs:1033`; Tier-3 never reads it, `diff.rs:1656`) | Component `line_starts_for_rope` 10 MiB: 2.702 ms p50, 1,048,648 B/op. `observe_scattered_10mb` 5.388 ms / 1,060,164 B → manual core (`diff_ropes`+apply, also drops D1+D-prescan): 2.586 ms / 10,964 B. Prescan alone accounts for the byte delta exactly | None behavioral (same table, different source). Guards: `docsync_props.rs:734` `large_file_10mb_diff_correctness`, `:107` `observe_props` | S | **DO** — removes a wasted 10 MiB scan + 1 MiB alloc per scattered keystroke above cap |
| O2 | Presize collects: `String::with_capacity(len)` before chunk `push_str` in `text()` ×2 + `slice_byte_range` (`shadow.rs:609`, `:807`, `:280`) | `text()` 10 MiB 2.771 ms / 16,253,000 B → cand 1.283 ms p50 (min 2.527→0.696 ms) / 10,485,792 B. `slice_byte` 64 KiB 3.19 µs / 75,840 B → 2.10 µs / 64,064 B. Output equal (`CHECK text_presized_equal`, `slice_cand_equal` = true) | Byte-identical output. Guard: `docsync_props.rs:644` snapshot/metadata suite | S | **DO** — 3.6× min-ratio on `text()`, −36% alloc bytes |
| O3 | `utf16_to_byte_in_str`: ASCII shortcut (`is_ascii` ⇒ identity) + 32 B SWAR block consume in place of per-char loop (`coords.rs:264`) | Unicode-at-end 256 KiB 182 µs → cand 64 µs p50 (min 160→57 µs, 2.8×). ASCII near-end 181 µs → 3.0 µs (60×). Differential: 12,722 cases, 0 mismatches incl. Ok/Err+message | Error contract preserved exactly (surrogate-split + OOB messages). Guard: `docsync_props.rs:211` `coord_roundtrip_props` | S | **DO** — called 2×/edit by `apply_edits_to_string` (`diff.rs:1844`) and LSP/search callers |
| D1 | Drop post-apply `rope_equals_str` re-verification in the same fallback (`shadow.rs:1089`) | Component `rope_equals_str` 10 MiB 0.781 ms p50. Included in O1 manual-core delta above | Touches the belt-and-suspenders check beyond tier `verify_whole` (`diff.rs:789`). Guard if done: `docsync_props.rs:429` reference model | S | **DEFER** — safety net; owner call (see §4) |
| D2 | Single-alloc `slice_line_text(_rope)`: strip break by range end before one presized collect (`shadow.rs:256`, `:592`) | All-lines 256 KiB: allocs/line 1.82→0.93, B/line 82→42; time p50 3.464→2.421 ms but min 2.226→2.330 ms (wash under load). Differential 0 mismatches | Byte-identical lines. Guard: `docsync_props.rs:644` | S | **DEFER** — alloc win only; bundle with O2, claim no time gain |
| N1 | `memchr2_iter`→one-shot `memchr2` in tier-2/fill/exotic (`diff.rs:496`, `:682`; `shadow.rs:302`) | Split+hash 256 KiB iter 67.2 µs vs one-shot 67.7 µs. Exotic count 10 MiB iter 255 µs vs public one-shot 290 µs. The ~50× note at `coords.rs:324` does not reproduce with memchr 2.8.4 here | Segmentation must stay peek-identical (`\r`+next-break rule) | S | **NO** — measured wash |
| N2 | Proto `utf16_len` 32 B SWAR variant (`edit.rs:22`) | CJK 4 KiB: base 624 ns vs cand 481 ns (run flipped vs earlier run 593 vs 694 ns). Emoji 617 vs 465 ns. Workload-dependent, ≤0.6 µs absolute | Identical counts (208-case differential, 0 mismatches) | S | **NO** — unstable sign, negligible absolute |
| N3 | Hand-written `Serialize` for `DocDelta` (`edit.rs:416`) | Ser-only 1-edit: derive 192 ns/1 alloc vs hand 191 ns/7 allocs. 4-edit: 368 ns/1 vs 366 ns/13. Parse-only 321 ns dominates roundtrip. Hand output byte-identical (verified) | Wire format must stay byte-identical | M | **NO** — zero gain, worse allocs, compat risk |
| N4 | `EditList` inline capacity 2→4 (`edit.rs:299`) | k=3 collect: 43 ns + 1 alloc/96 B → SmallVec4 20 ns/0 alloc. But `EditList` 56→104 B, `DocDelta` 88→~136 B taxes every clone/history push (`TextEdit`=24 B); scattered diffs emit 5 edits (still spill); typing delta = 1 edit | Clone size on hot delta path | S | **NO** — pays on every delta to win only at k=3–4 |
| N5 | Fx-style hasher for Tier-3 chunk interner (`diff.rs:78`, default SipHash) | 2,400 inserts: default 25.3 µs vs fx replica 10.9 µs ≈ 14 µs saved per `diff_10mb` (0.4% of 3.77 ms). Token streams identical (verified) | Token identity only; `verify_whole` guards | S | **NO** — measured, absolute negligible |
| N6 | 4-lane `hash_line` (`diff.rs:566`) | Split+hash 256 KiB: base 67.7 µs vs lanes 66.0 µs (~40 B lines starve lanes). Hash is bucket-only; equality byte-verified | None (ephemeral tokens) | M | **NO** — wash on real line lengths |
| N7 | Single-edit fast path in `apply_edits_to_rope` (skip spans Vec + second validation, `diff.rs:1929`) | 1,287 ns vs raw `try_insert` oracle 470 ns; validation+spans ≈0.8 µs/op absolute. `apply_local`+echo pair is 9.4 µs total | Validate-before-mutate invariant (`diff.rs:1924`) | M | **NO** — rope edit itself dominates; floor reached |

## 3. Floors reached (measurement that proves it)

- **`diff_10mb` decomposition** (3.770 ms p50): CDC fold-hash of both middles (replica of `diff.rs:1292`) 0.834 ms; `verify_whole` proxy (`rope_equals_str`) 0.781 ms; prefix/suffix memcmp ≈0.10 ms (estimate at measured memcmp rate 0.496 ms/10 MiB); interner 0.025 ms. Residual ≈2.0 ms = scanner feed over 10,571 rope chunks + gear evaluation + Myers (unmeasured split). Total scanned ≈28 MiB ≈2.3× the memcpy-rate pass floor (memcpy 10 MiB 0.583 ms same run). Not a strict floor, but every remaining pass is load-bearing; the next lever is pass elimination via the ADR-0002 upstream delta, not micro-opt (Tier-3 already W4-folded).
- **`coords`/`snapshot`/`validate`**: batch 5k ascii 17.1 µs at 0.0 allocs/op steady-state; singles 44–220 ns at 0 allocs; `snapshot` 11 ns at 0 allocs (shared rope root, `shadow.rs:1330`); `validate_edits` 1–2 ns. Nothing left worth a branch.
- **`hash_bytes`**: 0.798 ms vs memcpy 0.583 ms same run (1.37× time) — multiply-chain at bandwidth. `hash_rope` chunk-boundary tax +16% (min-ratio run).
- **Ropey `simd` feature — what it enables (verified source + A/B)**: `ropey =1.6.1` features `["simd","cr_lines"]` (`Cargo.toml` workspace pins) turns on `str_indices/simd`, i.e. `ByteChunk = __m128i` (SSE2, baseline on x86_64 → no runtime dispatch, no `-C target-cpu` needed, stable-safe) for bulk char/UTF-16 counting in ropey `str_utils.rs`. A/B (`research/probes/w29-perf-doc-proto/ropey-ab/`): build/insert recount `from_str` 193 vs 235 µs, clone+insert 712 vs 800 ns (simd on/off); aggregate/prefix queries (`len_utf16_cu`, `try_byte_to_char`) equal. Already correctly enabled — keep, no change.
- **`observe` single-char**: 0.819 ms @10 MiB ≈ two memcmp passes to first/last diff (memcmp full 0.496 ms) + rope edit. Whole-value floor without the ADR-0002 delta event; 20× under the 16 ms class budget.
- **Observed anomaly (not perf)**: tier-2 `fill_line_starts_*`/interning peek rule (`diff.rs:499`, `:697`) merges `\r\r` into one segment (peek tests position only, not `\n`), unlike `coords.rs:352` scan. Reconstruction stays correct via `verify_whole` (`diff.rs:789`); cost: coarser tier-2 windows on CR-only text with empty lines. Owner decision in §4.

## 4. For the owner (one decision each)

1. Apply O1+O2+O3 as one `scode-doc` patch (sites in §2); add to `docs/prd/040-editor-substrate.md` §8: "Scattered-fallback `observe()` ≤5 ms p95 at 10 MB, same gate as `diff_10mb`; no line-start prescan above `diff_byte_cap`." — DECIDE
2. D1: keep the post-apply `rope_equals_str` safety net (recommended) or drop it for −0.78 ms @10 MiB coupled to tier-internal `verify_whole`. — DECIDE
3. Tier-2 `\r\r` segmentation (`diff.rs:499`): fix to `coords` semantics for uniform line tables, or accept verify-guarded coarse windows on CR-only text. — DECIDE
4. D2 rides with O2 (alloc-only claim). — DECIDE (bundle)

## 5. Probes

`research/probes/w29-perf-doc-proto/`: `Cargo.toml`+`Cargo.lock` (empty `[workspace]`, path deps, root-lock versions), `src/main.rs` + `src/cand.rs` (zero comments; candidates + differentials), `results.txt` (run-3 stdout), `ropey-ab/` (simd A/B sources + outputs), `README.md` with the one rerun command per number. No `target/`, no fixtures (all generated in-process). Scratch kept at `$HOME/cache/w29-perf-doc-proto/`.

hc send t5g 'w29-perf-doc-proto: DONE 3/2/7 observe_scattered_10MB prescan removal saves 2.70ms p50 (5.39ms to 2.59ms manual core, 1,060,164B to 10,964B per op)'