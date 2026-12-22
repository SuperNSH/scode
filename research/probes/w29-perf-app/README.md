# w29-perf-app probe

Probe binary for `research/notes/w29-perf-app.md`. Measures the scode-app
per-keystroke pipeline (sync stages), the input-edit conversion variants
(v0 = current `features.rs` logic, v1 = moved-String, v3/v4 = no-evolving-text
single-pass; v0 is kept as in-process oracle and differentially tested
300/300), find/replace on 10 MB, save, session opens, workspace search,
quick-open, hashers, and (mode `mock`) the mock-LSP pipeline: edit burst
coalescing via the mock record file, idle poll cost, and draining 1000
queued completions.

`src/alloc_tracker.rs` is a verbatim copy of
`crates/scode-bench/src/alloc_tracker.rs` (counting global allocator) as
prescribed by `research/briefs/W29-common.md`; it is the only file here
containing `unsafe` (the `GlobalAlloc` impl).

Build and run (one command per mode; fixtures and logs are written under
`$HOME/cache/w29-perf-app/`, quick-open reuses the w13 100k fixture):

    cargo build --release --offline --manifest-path research/probes/w29-perf-app/Cargo.toml
    $CARGO_TARGET_DIR/release/w29-perf-app-probe sync
    $CARGO_TARGET_DIR/release/w29-perf-app-probe mock

The session-opens row is cold-storage only: delete `$HOME/cache/w29-perf-app/fixsess/` before a run that must reproduce it (a warm re-run hits already-restored documents at ~20 µs/open instead of ~2.6 ms/open).