# W6-bench — scode-bench budgeted scenarios (syntax / index / workspace / lsp)

| Status | Done locally on opt/w6-bench (not pushed); 8 of 9 new audit rows PASS, syntax_register_pack FAIL (known) |
| Owner | W6-bench worker (brief research/briefs/W6-bench.md) |
| Last updated | 2026-12-14 |
| Depends on | PRD 100 §§3–5; research/notes/W5-{syntax,index,workspace,lsp}.md |

Method: warmup untimed, >=30 timed samples per metric (reparse = 320 one-char edits, one sample per edit; quick-open = 30 queries), outliers kept, allocs/bytes from AllocGuard over timed segments only; every new scenario also runs at tiny() scale under cargo test. The 100k tree is built once per process under $HOME/cache/w6-bench-fixtures/index-100000-tree (.complete-100000 marker, reused when present; fixture name marks it cached). --all wall time: 23 s cold (includes building the 100k tree), under the ~3 min budget.

## Audit table (exactly as printed; exit 1 from the one FAIL, JSON written first)
```
Scenario                         Fixture                              Metric                        p50        p95        p99 Budget p95  Verdict
-------------------------------- ------------------------------------ ---------------------- ---------- ---------- ---------- ----------  ---------
observe_typing_10k_lines         rust-lines-10000                     observe_to_delta_ms        0.0234     0.0304     0.0379       2.00  PASS
observe_typing_large             sized-code-1048576-bytes             observe_to_delta_ms        0.0396     0.0464     0.0599          -  NO-BUDGET
observe_typing_large             sized-code-10485760-bytes            observe_to_delta_ms        0.9739     1.2560     2.6948          -  NO-BUDGET
diff_256kb_scattered             sized-code-262144-bytes              diff_ms                    0.2748     0.3734     0.3955       5.00  PASS
diff_10mb                        sized-code-10485760-bytes            diff_ms                    4.0288     4.4720     7.3129       5.00  PASS
diff_single_line_5mb             single-line-json-5242880-bytes       diff_ms                    1.8663     2.1181     2.2688          -  NO-BUDGET
coords_batch_5k                  rust-lines-10000-coords-5000         coords_batch_ms            0.0352     0.0417     0.0708          -  NO-BUDGET
apply_local_echo_reconcile       sized-code-262144-bytes              apply_local_echo_ms        0.0107     0.0122     0.0238          -  NO-BUDGET
snapshot_10mb                    sized-code-10485760-bytes            snapshot_ms                0.0000     0.0001     0.0001          -  NO-BUDGET
syntax_initial_highlight_1k      rust-lines-1000                      highlight_ms              17.1028    18.6260    20.6733      30.00  PASS
syntax_reparse_1char_1k          rust-lines-1000                      reparse_ms                 1.7727     3.2301     4.1102       8.00  PASS
syntax_register_pack             builtin-rust-pack                    register_ms               25.8930    29.9121    34.1345       5.00  FAIL
index_100k_warm                  generated-100000-file-tree-cached    index_ms                 391.4805   484.7506   584.8142    2000.00  PASS
quick_open_100k                  generated-100000-file-tree-cached    quick_open_ms             11.2691    31.6292    37.3004      50.00  PASS
workspace_save_1mb               filler-1048576-bytes                 save_ms                    5.4173     6.2936     6.3890      20.00  PASS
workspace_detect_encoding_1mb    1048576b-utf8+utf16le                detect_ms                  0.0019     0.0236     0.0244       2.00  PASS
lsp_client_overhead              mock-completion-reply-in-process     overhead_ms                0.0006     0.0009     0.0009       5.00  PASS
lsp_diagnostics_5k               5000-json-diagnostics                diagnostics_ms             3.7270     4.6125     4.7030      20.00  PASS
```
## New-row allocations (timed ops only, same run)
| Scenario | allocs/op | bytes/op |
|---|---:|---:|
| syntax_initial_highlight_1k | 4.00 | 294504.0 |
| syntax_reparse_1char_1k | 2.38 | 60708.2 |
| syntax_register_pack | 1212.00 | 485409.0 |
| index_100k_warm | 629916.50 | 113522709.2 |
| quick_open_100k | 3148.33 | 4603479.1 |
| workspace_save_1mb | 4.00 | 222.0 |
| workspace_detect_encoding_1mb | 0.00 | 0.0 |
| lsp_client_overhead | 12.00 | 2452.0 |
| lsp_diagnostics_5k | 25410.13 | 3177973.5 |
## Honest misses / harness limits
- syntax_register_pack FAIL is the expected known miss (W5-syntax: ~26 ms on this VM vs 5 ms; fallback = compile only the active pack at startup, lazily compile folds/brackets, prune non-theme patterns).
- lsp_client_overhead could not use the full framed path: CappedLspReader::next_frame needs a tokio AsyncBufRead and Client::start needs a tokio Handle, and the brief allows scode-bench only the five named crate deps (no tokio edge), which also blocks the mock-common include! route (it still needs a Handle). Measured instead: public encode_frame for request + scripted reply, plus the bench's JSON body decode, against an in-process peer (zero scripted delay, nothing to subtract); header parsing is the one excluded step. Cross-check: W5 full-path Divan median 850.7 ns vs this p95 0.0009 ms.
- Syntax fixtures are fixtures::rust_lines per the brief (denser than the W5 bench source), so highlight/reparse sit above W5 Divan medians but inside budget.
- Verify: cargo fmt --check OK; cargo test -p scode-bench 47 passed; clippy -D warnings OK; release --self-test PASS (18 tiny records); --all exit 1 solely from the register FAIL, 18 records in target/bench-core-w6.json.
