# Brief W4-gear-swar — SWAR the Tier-3 gear scan (the last real hot-spot)

Worktree: `/home/thragg/nsh/scode-wt-w4-gear` (branch `opt/w4-gear-swar`).
Scope: **ONLY `crates/scode-doc/src/diff.rs`** (the CDC scanner: `GEAR`, `GEAR_PAIR_LOW6`, `gear_low6`, `CDC_*` consts, `CdcScanner::process_block`) (+ report `research/notes/W4-gear-swar.md`). You may add unit tests inside the existing `#[cfg(test)] mod tests` in `diff.rs`.
Do NOT touch `hash.rs`, `coords.rs`, `shadow.rs`, `lib.rs`, any other crate, or `docs/`.
Keep `#![forbid(unsafe_code)]` (pure safe Rust — `u64::from_le_bytes`, `count_ones`, `trailing_zeros`, masked adds only). Keep every public signature. Keep the chunk-bound invariant: no chunk exceeds `CDC_MAX_BYTES`; every cut on a UTF-8 char boundary; chunks tile the span.

## Context
`diff_10mb` is the only scenario near its budget (5 ms p95). On this 6-vCPU VM it measures p50 3.6–4.0 ms, p95 3.9–5.2 ms (noisy neighbours). The Tier-3 cost is dominated by the gear scan over the narrowed middle: `gear_low6` is evaluated every 128 bytes (3 pair-table loads + shifts), and the 4-lane `FastHasher64::write_block` runs on every 32-byte block. Memory bandwidth for the 10 MB prefix/suffix memcmp is ~1.2 ms and is the floor.
Read: `research/notes/W2-hash-diff.md` (how the gear predicate was derived), `research/notes/W3-review.md` (the equivalence proof standard: 0 mismatches / 5,013,460 positions), `research/notes/ROOT-CORE-SUMMARY.md` §5.

## Tasks
1. **Baseline first** (private target dir!): `CARGO_TARGET_DIR=$HOME/cache/w4-target cargo run --release -p scode-bench -- --scenario diff_10mb --scenario diff_single_line_5mb` three times; and `cargo bench -p scode-doc --bench doc_bench -- diff_block_mode`. Record p50/p95/p99 and Divan medians.
2. **Profile the scan** with a scratch crate (outside the repo, under `$HOME/cache`, NOT `/tmp` — it is 92% full): time (a) Tier-1 prefix/suffix, (b) `cdc_tokenize_old`/`new`, (c) chunk hashing, (d) imara over tokens, (e) hunk trim + verify, on the `diff_10mb` fixture. Report the table. Only optimize what the table says is big.
3. **Optimize the gear predicate** (expected the biggest lever in (b)):
   - The predicate at an evaluation point depends only on the last 6 bytes (low 6 bits of the rolling gear). Evaluate it over 32-byte blocks WITHOUT per-byte table loads: build the low-6-bit contribution with SWAR over the four `u64` words of the block (each byte's `GEAR[b] & 0x3F` can be pre-reduced; the shift structure `h = (h<<1) + G[b]` means the 6-bit result at position p is `sum_{i<6} (GEAR[b_{p-i}] & 0x3F) << i` mod 64 — compute that for all 4 candidate evaluation points (every 128 B = every 4th block) with masked adds, or keep the pair table but load 2 pairs per `u32` with `u64` extracts). Measure; keep the faster.
   - Consider evaluating every 64 B with a 7-bit mask instead of every 128 B with 6 bits only if it is faster end-to-end (same expected chunk size ≈ 8 KiB; chunk size distribution must stay in `[CDC_MIN, CDC_MAX]`).
   - **Prove equivalence** the way W3-review did: a unit test (or scratch binary) that runs a full byte-by-byte rolling gear over ≥ 5 M random positions (alphabet incl. multi-byte UTF-8, `\n`, `\r`) and asserts the optimized predicate equals the reference at every evaluation point. Zero mismatches required. Also assert the resulting chunk boundaries on 200 random texts are identical between reference and optimized.
4. **Chunk hashing**: if (c) is > 15% of the total, try hashing only every 2nd 32-byte block into the lanes (64-byte granularity; the hash is a token identity, not a checksum — collisions across different content are caught by `verify_whole` anyway). Measure the token-collision rate on the fixtures before/after (must stay ~0 on real text).
5. **Do not** touch Tier-1/2 or `verify_whole`.

## Acceptance
- `diff_10mb` p50 improves by ≥ 20% on the same box (report all three runs before/after; if the box is noisy, interleave before/after 3× as the orchestrator did and report both ranges).
- `diff_single_line_5mb` does not regress.
- All existing tests + your new equivalence tests green; clippy `-D warnings` clean; `cargo fmt` clean.
- `diff::tests::cdc_chunks_bounded_when_every_block_boundary_is_mid_char` still passes (chunk bound + char boundaries + tiling).

## Verification (private target dir)
```sh
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=$HOME/cache/w4-target
cargo fmt -p scode-doc
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run --release -p scode-bench -- --scenario diff_10mb --scenario diff_single_line_5mb --scenario diff_256kb_scattered --audit
cargo bench -p scode-doc --bench doc_bench -- diff_block_mode
```

Report (≤ 50 lines) to `research/notes/W4-gear-swar.md`: the profile table, the equivalence result, before/after numbers, and what was rejected.
Commit on `opt/w4-gear-swar` (DO NOT push): `git add crates/scode-doc research/notes/W4-gear-swar.md && git commit -m 'opt(doc): wave 4 gear scan (SWAR predicate, equivalence-tested)'`.
Do NOT start subagents.