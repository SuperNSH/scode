## Table 1 — baseline (lto=thin, codegen-units=1, default target-cpu): p50/p95/allocs/bytes per row

Both runs via `cargo run --release -p scode-bench -- --all --audit`; load 5.1–6.7 (run 1), 5.5 (run 2).

| scenario | hot fn (file) | p50 r1/r2 (ms) | p95 r1/r2 (ms) | allocs/op | bytes/op | budget p95 (source) | verdict |
|---|---|---:|---:|---:|---:|---|---|
| observe_typing_10k_lines | ShadowDoc::observe (scode-doc/src/shadow.rs:1124) | 0.0278 / 0.0213 | 0.0355 / 0.0241 | 3.77 | 275 | 2.00 (PRD 030 §5 (v0 gate)) | PASS |
| observe_typing_large [1048576 B] | ShadowDoc::observe (scode-doc/src/shadow.rs:1124) | 0.0469 / 0.0372 | 0.0586 / 0.0454 | 3.77 | 275 | — | PASS |
| observe_typing_large [10485760 B] | ShadowDoc::observe (scode-doc/src/shadow.rs:1124) | 1.0313 / 0.7809 | 1.3218 / 1.0331 | 3.77 | 275 | — | PASS |
| diff_256kb_scattered | diff_ropes (scode-doc/src/diff.rs:1820) | 0.2426 / 0.2501 | 0.2974 / 0.2967 | 17.00 | 1144 | 5.00 (tasks/M1.md M1-03) | PASS |
| diff_10mb | tier3_cdc_diff (scode-doc/src/diff.rs:1656) | 3.3939 / 2.8068 | 3.9293 / 3.0827 | 30.00 | 31642 | 5.00 (PRD 040 §8) | PASS |
| diff_single_line_5mb | tier3_cdc_diff (scode-doc/src/diff.rs:1656) | 1.8757 / 0.9596 | 1.9781 / 1.2842 | 30.00 | 11160 | — | PASS |
| coords_batch_5k | batch_byte_to_line_col (scode-doc/src/coords.rs:2319) | 0.0171 / 0.0166 | 0.0316 / 0.0175 | 0.00 | 0 | — | PASS |
| apply_local_echo_reconcile | apply_local (scode-doc/src/shadow.rs:1149) + observe (:1124) | 0.0088 / 0.0075 | 0.0103 / 0.0088 | 4.00 | 158 | — | PASS |
| snapshot_10mb | ShadowDoc::snapshot (scode-doc/src/shadow.rs:1330) | 0.0000 / 0.0001 | 0.0001 / 0.0001 | 0.00 | 0 | — | PASS |
| syntax_initial_highlight_1k | Document::open (scode-syntax/src/document.rs:867) + highlight (:1123) | 12.2911 / 10.9831 | 19.8339 / 13.0355 | 27.00 | 390080 | 30.00 (PRD 050 §8) | PASS |
| syntax_reparse_1char_1k | Document::reparse (scode-syntax/src/document.rs:947) | 1.7632 / 1.4670 | 10.2175 / 9.2558 | 2.38 | 60708 | 8.00 (PRD 100 §2) | FAIL |
| syntax_register_pack | Pack::compile (scode-syntax/src/pack.rs:193) + Registry::register (:339) | 28.4112 / 22.9282 | 34.5466 / 23.7501 | 1212.00 | 485409 | 5.00 (PRD 050 §8) | FAIL |
| index_100k_warm | scode_index::open_best (scode-index/src/lib.rs:354) + wait_ready | 312.4865 / 261.9289 | 511.8544 / 327.4760 | 934600.90 | 171417288 | 2000.00 (PRD 090 §13) | PASS |
| quick_open_100k | FffIndex::search_paths (scode-index/src/fff_engine.rs:765) | 5.8826 / 5.4416 | 9.5454 / 14.6973 | 3557.57 | 11658031 | 50.00 (PRD 100 §2) | PASS |
| workspace_save_1mb | LocalFs::write_atomic (scode-workspace/src/fs.rs:202) | 5.3586 / 4.6070 | 5.8300 / 5.1174 | 4.00 | 222 | 20.00 (PRD 090 §13) | PASS |
| workspace_detect_encoding_1mb | scode_workspace::detect (scode-workspace/src/encoding.rs:807) | 0.0021 / 0.0020 | 0.0249 / 0.0217 | 0.00 | 0 | 2.00 (PRD 090 §13) | PASS |
| lsp_client_overhead | encode_frame (scode-lsp/src/transport.rs:337) + serde_json | 0.0005 / 0.0005 | 0.0006 / 0.0006 | 12.00 | 2452 | 5.00 (PRD 060 §9) | PASS |
| lsp_diagnostics_5k | parse_publish_diagnostics (scode-lsp/src/features.rs:145) + convert_diagnostics (:98) | 3.2410 / 3.3308 | 3.3509 / 3.6877 | 20004.00 | 2760516 | 20.00 (PRD 100 §2) | PASS |

## Table 2 — build-profile experiments: p50 (ms) run 1 / run 2 (A-A-B-B, each via `cargo run`)

Load (1-min) at run start: base 5.14/5.49; fat 5.07/5.49→8.65; v3 4.80/4.80→5.35; pgo 5.78/5.78; abort 9.4/9.4.

| scenario | base | lto=fat | target-cpu=x86-64-v3 | PGO (trained on --all) | panic=abort |
|---|---:|---:|---:|---:|---:|
| observe_typing_10k_lines | 0.0278 / 0.0213 | 0.0972 / 0.0211 | 0.0218 / 0.0218 | 0.0210 / 0.0265 | 0.0247 / 0.0208 |
| observe_typing_large [1048576 B] | 0.0469 / 0.0372 | 0.0443 / 0.0374 | 0.0379 / 0.0374 | 0.0350 / 0.0376 | 0.0401 / 0.0376 |
| observe_typing_large [10485760 B] | 1.0313 / 0.7809 | 0.9519 / 1.1219 | 0.8250 / 0.9403 | 0.6894 / 1.3261 | 1.3695 / 0.7956 |
| diff_256kb_scattered | 0.2426 / 0.2501 | 0.2851 / 0.2329 | 0.2437 / 0.2403 | 0.2166 / 0.2313 | 0.2829 / 0.2198 |
| diff_10mb | 3.3939 / 2.8068 | 3.2199 / 2.9148 | 2.9857 / 2.9274 | 2.8932 / 2.9742 | 9.5673 / 3.0321 |
| diff_single_line_5mb | 1.8757 / 0.9596 | 1.3593 / 1.1369 | 1.4188 / 1.0546 | 1.1296 / 0.9781 | 5.9923 / 1.1775 |
| coords_batch_5k | 0.0171 / 0.0166 | 0.0182 / 0.0178 | 0.0182 / 0.0180 | 0.0148 / 0.0143 | 0.0185 / 0.0170 |
| apply_local_echo_reconcile | 0.0088 / 0.0075 | 0.0082 / 0.0075 | 0.0078 / 0.0075 | 0.0082 / 0.0078 | 0.0078 / 0.0072 |
| snapshot_10mb | 0.0000 / 0.0001 | 0.0000 / 0.0000 | 0.0000 / 0.0000 | 0.0001 / 0.0001 | 0.0000 / 0.0000 |
| syntax_initial_highlight_1k | 12.2911 / 10.9831 | 11.7582 / 11.3465 | 11.3855 / 10.6511 | 10.3580 / 10.5061 | 25.4708 / 11.3881 |
| syntax_reparse_1char_1k | 1.7632 / 1.4670 | 1.8925 / 1.9951 | 1.3941 / 1.4411 | 1.4720 / 1.5473 | 1.6399 / 1.8935 |
| syntax_register_pack | 28.4112 / 22.9282 | 25.5231 / 31.9383 | 24.5232 / 26.4591 | 24.9521 / 27.4051 | 30.2287 / 28.9889 |
| index_100k_warm | 312.4865 / 261.9289 | 282.0629 / 426.6172 | 396.3498 / 294.8466 | 297.0026 / 445.2102 | 661.9236 / 329.4851 |
| quick_open_100k | 5.8826 / 5.4416 | 10.7773 / 18.3509 | 15.4947 / 4.6951 | 7.7373 / 9.0568 | 21.9112 / 6.0974 |
| workspace_save_1mb | 5.3586 / 4.6070 | 5.5379 / 10.7835 | 9.8225 / 5.5468 | 5.6452 / 7.7133 | 13.3064 / 4.8190 |
| workspace_detect_encoding_1mb | 0.0021 / 0.0020 | 0.0018 / 0.0022 | 0.0010 / 0.0011 | 0.0018 / 0.0017 | 0.0019 / 0.0025 |
| lsp_client_overhead | 0.0005 / 0.0005 | 0.0005 / 0.0007 | 0.0006 / 0.0006 | 0.0005 / 0.0005 | 0.0008 / 0.0006 |
| lsp_diagnostics_5k | 3.2410 / 3.3308 | 3.2739 / 11.8807 | 4.7662 / 3.7005 | 2.1256 / 3.5305 | 11.5421 / 3.5860 |

## Table 3 — interleaved re-runs of the saved binaries (A-B-A-B, 3 rounds each, load 6.3–11.7): min-of-3 p50 (ms) and ratio vs base min-of-3

| scenario | base min | fat min (ratio) | v3 min (ratio) | pgo min (ratio) | abort min (ratio) |
|---|---:|---:|---:|---:|---:|
| observe_typing_10k_lines | 0.0223 | 0.0201 (0.902) | 0.0222 (0.996) | 0.0189 (0.849) | 0.0228 (1.024) |
| observe_typing_large [1048576 B] | 0.0394 | 0.0378 (0.959) | 0.0391 (0.993) | 0.0345 (0.876) | 0.0379 (0.962) |
| observe_typing_large [10485760 B] | 0.7185 | 0.7915 (1.102) | 0.9626 (1.340) | 0.8924 (1.242) | 0.8958 (1.247) |
| diff_256kb_scattered | 0.2115 | 0.2202 (1.041) | 0.2396 (1.133) | 0.1904 (0.900) | 0.2403 (1.136) |
| diff_10mb | 2.8879 | 2.9099 (1.008) | 3.1494 (1.091) | 3.2707 (1.133) | 3.1095 (1.077) |
| diff_single_line_5mb | 1.1549 | 1.0718 (0.928) | 1.2644 (1.095) | 1.3151 (1.139) | 0.8894 (0.770) |
| coords_batch_5k | 0.0164 | 0.0175 (1.068) | 0.0175 (1.070) | 0.0145 (0.885) | 0.0175 (1.069) |
| apply_local_echo_reconcile | 0.0075 | 0.0075 (0.999) | 0.0072 (0.958) | 0.0074 (0.990) | 0.0075 (0.997) |
| snapshot_10mb | 0.0000 | 0.0000 (1.000) | 0.0000 (1.000) | 0.0001 (1.250) | 0.0000 (1.000) |
| syntax_initial_highlight_1k | 10.1618 | 10.1214 (0.996) | 10.9248 (1.075) | 10.9065 (1.073) | 9.6911 (0.954) |
| syntax_reparse_1char_1k | 1.3922 | 1.3808 (0.992) | 1.4305 (1.028) | 1.4278 (1.026) | 1.4489 (1.041) |
| syntax_register_pack | 22.4025 | 21.6657 (0.967) | 22.5375 (1.006) | 22.2117 (0.991) | 24.6464 (1.100) |
| index_100k_warm | 305.8432 | 289.1690 (0.945) | 300.1820 (0.981) | 237.6603 (0.777) | 267.9546 (0.876) |
| quick_open_100k | 6.6439 | 7.1463 (1.076) | 4.7590 (0.716) | 4.2851 (0.645) | 6.4891 (0.977) |
| workspace_save_1mb | 4.4785 | 5.4202 (1.210) | 5.2580 (1.174) | 5.4142 (1.209) | 5.2534 (1.173) |
| workspace_detect_encoding_1mb | 0.0021 | 0.0017 (0.831) | 0.0010 (0.459) | 0.0019 (0.898) | 0.0017 (0.821) |
| lsp_client_overhead | 0.0005 | 0.0005 (1.000) | 0.0005 (1.019) | 0.0005 (0.944) | 0.0005 (0.981) |
| lsp_diagnostics_5k | 3.3529 | 3.2508 (0.970) | 3.4156 (1.019) | 2.1519 (0.642) | 3.3635 (1.003) |

- geomean of min-of-3 ratios, fat: 0.993 over 13 non-I/O rows with base p50 > 0.5 µs
- geomean of min-of-3 ratios, v3: 1.060 over 13 non-I/O rows with base p50 > 0.5 µs
- geomean of min-of-3 ratios, pgo: 0.964 over 13 non-I/O rows with base p50 > 0.5 µs
- geomean of min-of-3 ratios, abort: 1.022 over 13 non-I/O rows with base p50 > 0.5 µs
