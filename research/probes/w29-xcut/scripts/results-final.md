## Table 3 — min p50 (ms) over all 5 runs per variant (2 × `cargo run` + 3 interleaved rounds; 1-min load 3.3–11.7, siblings building) and ratio vs base min

| scenario | base min | lto=fat min (ratio) | x86-64-v3 min (ratio) | PGO min (ratio) | panic=abort min (ratio) | consistent? |
|---|---:|---:|---:|---:|---:|---|
| observe_typing_10k_lines | 0.0213 | 0.0210 (0.982) | 0.0218 (1.022) | 0.0210 (0.985) | 0.0208 (0.975) | v3 5/5 slower |
| observe_typing_large [1048576 B] | 0.0372 | 0.0372 (1.001) | 0.0374 (1.006) | 0.0350 (0.941) | 0.0376 (1.011) | fat 5/5 slower, v3 5/5 slower, abort 5/5 slower |
| observe_typing_large [10485760 B] | 0.7527 | 0.9137 (1.214) | 0.8250 (1.096) | 0.6894 (0.916) | 0.7956 (1.057) | fat 5/5 slower, v3 5/5 slower, abort 5/5 slower |
| diff_256kb_scattered | 0.2115 | 0.2202 (1.041) | 0.2403 (1.136) | 0.2163 (1.023) | 0.2198 (1.039) | fat 5/5 slower, v3 5/5 slower, pgo 5/5 slower, abort 5/5 slower |
| diff_10mb | 2.8068 | 2.9099 (1.037) | 2.9274 (1.043) | 2.8932 (1.031) | 3.0321 (1.080) | fat 5/5 slower, v3 5/5 slower, pgo 5/5 slower, abort 5/5 slower |
| diff_single_line_5mb | 0.9596 | 1.1361 (1.184) | 1.0546 (1.099) | 0.9781 (1.019) | 1.1775 (1.227) | fat 5/5 slower, v3 5/5 slower, pgo 5/5 slower, abort 5/5 slower |
| coords_batch_5k | 0.0164 | 0.0178 (1.089) | 0.0180 (1.099) | 0.0143 (0.875) | 0.0170 (1.042) | fat 5/5 slower, v3 5/5 slower, abort 5/5 slower |
| apply_local_echo_reconcile | 0.0075 | 0.0075 (1.000) | 0.0075 (1.004) | 0.0078 (1.044) | 0.0072 (0.964) | v3 5/5 slower, pgo 5/5 slower |
| snapshot_10mb | 0.0000 | 0.0000 (1.000) | 0.0000 (0.775) | 0.0001 (1.250) | 0.0000 (1.000) | pgo 5/5 slower |
| syntax_initial_highlight_1k | 10.1618 | 11.3465 (1.117) | 10.6511 (1.048) | 10.3580 (1.019) | 10.5821 (1.041) | fat 5/5 slower, v3 5/5 slower, pgo 5/5 slower, abort 5/5 slower |
| syntax_reparse_1char_1k | 1.4670 | 1.4423 (0.983) | 1.3941 (0.950) | 1.4720 (1.003) | 1.5222 (1.038) | pgo 5/5 slower, abort 5/5 slower |
| syntax_register_pack | 22.4025 | 25.5231 (1.139) | 24.4490 (1.091) | 24.9521 (1.114) | 23.2332 (1.037) | fat 5/5 slower, v3 5/5 slower, pgo 5/5 slower, abort 5/5 slower |
| index_100k_warm | 261.9289 | 282.0629 (1.077) | 294.8466 (1.126) | 297.0026 (1.134) | 262.6638 (1.003) | fat 5/5 slower, v3 5/5 slower, pgo 5/5 slower, abort 5/5 slower |
| quick_open_100k | 5.4416 | 10.3296 (1.898) | 4.6951 (0.863) | 6.6821 (1.228) | 6.0974 (1.121) | fat 5/5 slower, pgo 5/5 slower, abort 5/5 slower |
| workspace_save_1mb | 4.6070 | 4.8690 (1.057) | 5.2865 (1.147) | 4.9287 (1.070) | 4.8190 (1.046) | fat 5/5 slower, v3 5/5 slower, pgo 5/5 slower, abort 5/5 slower |
| workspace_detect_encoding_1mb | 0.0020 | 0.0017 (0.883) | 0.0010 (0.488) | 0.0017 (0.887) | 0.0018 (0.908) | — |
| lsp_client_overhead | 0.0005 | 0.0005 (0.981) | 0.0006 (1.037) | 0.0005 (0.872) | 0.0005 (0.985) | v3 5/5 slower |
| lsp_diagnostics_5k | 3.2410 | 3.2739 (1.010) | 3.5951 (1.109) | 2.1256 (0.656) | 3.3166 (1.023) | fat 5/5 slower, v3 5/5 slower, abort 5/5 slower |

- geomean of min-ratios, fat: 1.057 over 13 non-I/O rows with base p50 > 0.5 µs
- geomean of min-ratios, v3: 1.056 over 13 non-I/O rows with base p50 > 0.5 µs
- geomean of min-ratios, pgo: 0.954 over 13 non-I/O rows with base p50 > 0.5 µs
- geomean of min-ratios, abort: 1.038 over 13 non-I/O rows with base p50 > 0.5 µs

## Binary size and build time per variant

Read Table 3 with its caveat: the base min comes from the two quietest runs (first after pre-warm), so ratios of 1.00–1.25 are load, not codegen; only ratios well below 1.00 are real. `-p scode-bench`, 174–191 crates rebuilt per profile change (the profile hash is in every unit's fingerprint), `-j4` under load 5–10.

| variant | scode-bench bytes | Δ vs base | build s |
|---|---:|---:|---|
| base (lto=thin, codegen-units=1) | 14,571,264 | — | — (pre-warm 747 s incl. all targets) |
| lto=fat | 13,674,864 | −6.2 % | 273 |
| -C target-cpu=x86-64-v3 | 14,337,112 | −1.6 % | 220 |
| PGO (trained on `--all`) | 13,692,224 | −6.1 % | 284 + 248 (two builds) + 32 s training |
| panic=abort | 13,608,784 | −6.6 % | 265 |

`llvm-strip --strip-debug` on the base binary: 14,571,264 → 14,515,104 bytes (−0.4 %; `debug` is already off), `--strip-all`: 13,173,544 (−9.6 %; removes the symbol table PRD 030 §11 wants archived). PGO profile: 59,731 functions, 22 MB raw profraw.
