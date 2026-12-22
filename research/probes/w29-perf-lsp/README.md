# w29-perf-lsp probes

Two standalone binaries (own empty [workspace], path deps on the repo crates).
Every number in research/notes/w29-perf-lsp.md comes from these.

Re-run everything (from repo root, ~25 s after build):

    export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.bun/bin:$PATH"
    export TMPDIR=$HOME/cache/tmp CARGO_TARGET_DIR=$HOME/cache/perf-shared CARGO_BUILD_JOBS=4
    cp Cargo.lock research/probes/w29-perf-lsp/probe/Cargo.lock
    cp Cargo.lock research/probes/w29-perf-lsp/probe-nofloat/Cargo.lock
    cargo build --release --manifest-path research/probes/w29-perf-lsp/probe/Cargo.toml
    cargo build --release --manifest-path research/probes/w29-perf-lsp/probe-nofloat/Cargo.toml
    $CARGO_TARGET_DIR/release/w29-perf-lsp-probe
    $CARGO_TARGET_DIR/release/w29-float-probe

Notes:
- probe/src/alloc_tracker.rs is a verbatim copy of crates/scode-bench/src/alloc_tracker.rs
  (that file lives in a binary crate, so it cannot be depended on as a library).
- probe-nofloat pins plain serde_json (no float_roundtrip) for the cross-binary
  float-cost comparison; do not merge the two manifests.
- The main probe doubles as its own mock LSP server: when SCODE_MOCK_LSP is set
  it runs scode_lsp::mock_server::maybe_run_mock_server() (idle-client section).
- Add --skip-idle-client to skip the 10 s real-client idle measurement.
